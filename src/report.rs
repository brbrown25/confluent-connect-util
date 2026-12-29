//! Validation results, and how to print them.

use crate::error::ConnectUtilError;
use crate::validation::printable;
use serde::Serialize;
use serde_json::{json, Value};
use std::fmt::Write;

/// How `validate` prints its results.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Format {
    /// For people
    #[default]
    Text,
    /// For scripts
    Json,
    /// For code scanning, for example on GitHub pull requests
    Sarif,
}

/// One problem in a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub message: String,
    /// The option it is about, if it is set in the file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub option: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
}

/// The result for one connector.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ConnectorResult {
    pub name: String,
    /// `None` if the class could not be read.
    pub class: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    /// Why the connector was not checked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped: Option<String>,
    pub errors: Vec<Finding>,
    pub warnings: Vec<Finding>,
}

/// The result for one file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct FileResult {
    pub path: String,
    /// Why the file could not be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Finding>,
    pub connectors: Vec<ConnectorResult>,
}

/// The results of one run.
#[derive(Debug, Default)]
pub struct Results {
    pub files: Vec<FileResult>,
}

impl Results {
    fn connectors(&self) -> impl Iterator<Item = &ConnectorResult> {
        self.files.iter().flat_map(|file| &file.connectors)
    }

    fn unreadable(&self) -> Vec<&Finding> {
        self.files
            .iter()
            .filter_map(|file| file.error.as_ref())
            .collect()
    }

    fn invalid(&self) -> usize {
        self.connectors().filter(|c| !c.errors.is_empty()).count()
    }

    fn skipped(&self) -> usize {
        self.connectors().filter(|c| c.skipped.is_some()).count()
    }

    /// Whether the run failed. Files that cannot be read always fail; invalid and skipped
    /// connectors only do in strict mode.
    pub fn outcome(&self, strict: bool) -> Result<(), ConnectUtilError> {
        match self.unreadable().as_slice() {
            [] => {}
            [only] => return Err(ConnectUtilError::Config(only.message.clone())),
            several => {
                return Err(ConnectUtilError::Config(format!(
                    "{} files could not be read",
                    several.len()
                )))
            }
        }
        let problems: Vec<String> = [
            (self.invalid(), "connector configuration(s) are invalid"),
            (self.skipped(), "connector(s) could not be checked"),
        ]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, what)| format!("{count} {what}"))
        .collect();
        if strict && !problems.is_empty() {
            return Err(ConnectUtilError::Validation(problems.join(", ")));
        }
        Ok(())
    }

    pub fn render(&self, format: Format) -> Result<String, ConnectUtilError> {
        Ok(match format {
            Format::Text => self.text(),
            Format::Json => serde_json::to_string_pretty(&self.json())? + "\n",
            Format::Sarif => serde_json::to_string_pretty(&self.sarif())? + "\n",
        })
    }

    fn text(&self) -> String {
        let mut out = String::new();
        // Writing to a string cannot fail.
        let mut line = |text: String| writeln!(out, "{text}").expect("writing to a string");
        for file in &self.files {
            // A single error is what the command ends with, so do not say it twice.
            if file.error.is_some() && self.unreadable().len() == 1 {
                continue;
            }
            line(printable(&file.path));
            if let Some(error) = &file.error {
                line(format!("  ❌ {}", printable(&error.message)));
            }
            if file.connectors.is_empty() && file.error.is_none() {
                line("  Everything is commented out".to_string());
            }
            for connector in &file.connectors {
                let mark = match (&connector.skipped, connector.errors.is_empty()) {
                    (_, false) => "❌",
                    (Some(_), true) => "⚠️ ",
                    (None, true) => "✅",
                };
                let class = connector
                    .class
                    .as_ref()
                    .map(|class| format!(" ({})", printable(class)))
                    .unwrap_or_default();
                line(format!("  {mark} {}{class}", printable(&connector.name)));
                if let Some(reason) = &connector.skipped {
                    line(format!("     Not checked: {}", printable(reason)));
                }
                for (mark, findings) in [("", &connector.errors), ("⚠️  ", &connector.warnings)]
                {
                    for finding in findings {
                        let place = finding
                            .line
                            .map(|line| format!("line {line}: "))
                            .unwrap_or_default();
                        line(format!("     {mark}{place}{}", printable(&finding.message)));
                    }
                }
            }
            line(String::new());
        }
        if self.files.iter().all(|file| file.connectors.is_empty()) {
            return out;
        }
        line(format!(
            "Checked {} connector(s): {} invalid, {} not checked",
            self.connectors().count(),
            self.invalid(),
            self.skipped()
        ));
        out
    }

    fn json(&self) -> Value {
        json!({
            "valid": self.outcome(true).is_ok(),
            "summary": {
                "files": self.files.len(),
                "connectors": self.connectors().count(),
                "invalid": self.invalid(),
                "skipped": self.skipped(),
                "unreadable": self.unreadable().len(),
            },
            "files": self.files,
        })
    }

    /// <https://docs.oasis-open.org/sarif/sarif/v2.1.0/sarif-v2.1.0.html>
    fn sarif(&self) -> Value {
        let rule = |id: &str, description: &str, level: &str| {
            json!({
                "id": id,
                "shortDescription": { "text": description },
                "defaultConfiguration": { "level": level },
            })
        };
        let mut results = Vec::new();
        for file in &self.files {
            let mut add = |rule: &str, level: &str, message: String, line: Option<usize>| {
                results.push(json!({
                    "ruleId": rule,
                    "level": level,
                    "message": { "text": message },
                    "locations": [{
                        "physicalLocation": {
                            "artifactLocation": { "uri": uri(&file.path) },
                            "region": { "startLine": line.unwrap_or(1) },
                        }
                    }],
                }));
            };
            if let Some(error) = &file.error {
                add(
                    "unreadable-file",
                    "error",
                    error.message.clone(),
                    error.line,
                );
            }
            for connector in &file.connectors {
                let message = |text: &str| format!("Connector '{}': {text}", connector.name);
                if let Some(reason) = &connector.skipped {
                    add(
                        "not-checked",
                        "warning",
                        message(&format!("not checked, because {reason}")),
                        connector.line,
                    );
                }
                for (rule, level, findings) in [
                    ("invalid-configuration", "error", &connector.errors),
                    ("suspicious-configuration", "warning", &connector.warnings),
                ] {
                    for finding in findings {
                        add(rule, level, message(&finding.message), finding.line);
                    }
                }
            }
        }
        json!({
            "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
            "version": "2.1.0",
            "runs": [{
                "tool": {
                    "driver": {
                        "name": "connect-util",
                        "version": env!("CARGO_PKG_VERSION"),
                        "informationUri": "https://github.com/brbrown25/confluent-connect-util",
                        "rules": [
                            rule("invalid-configuration", "The connector would be rejected or would not work", "error"),
                            rule("suspicious-configuration", "Probably a mistake", "warning"),
                            rule("not-checked", "The connector could not be checked", "warning"),
                            rule("unreadable-file", "The file could not be read", "error"),
                        ],
                    }
                },
                "results": results,
            }],
        })
    }
}

/// A path as a relative URI, as code scanning expects it.
fn uri(path: &str) -> String {
    let path = path.replace('\\', "/");
    let mut uri = String::new();
    for byte in path.trim_start_matches("./").bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/:".contains(&byte) {
            uri.push(byte as char);
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri
}

/// The configuration option that a message is about: the one after "for field", or else the first
/// one it names.
pub fn option_in<'a>(message: &str, options: impl Iterator<Item = &'a String>) -> Option<&'a str> {
    let start = message.find("for field '").map_or(0, |i| i + 10);
    let text = &message[start..];
    let is_part = |c: char| c.is_ascii_alphanumeric() || "._-$".contains(c);
    options
        .filter_map(|option| {
            text.match_indices(option.as_str())
                .find(|(index, _)| {
                    let after = text[index + option.len()..].trim_start_matches('.');
                    !text[..*index].ends_with(is_part) && !after.starts_with(is_part)
                })
                .map(|(index, _)| (index, std::cmp::Reverse(option.len()), option.as_str()))
        })
        .min()
        .map(|(_, _, option)| option)
}

/// The line, counted from 1, that `offset` is on.
pub fn line_at(content: &str, offset: usize) -> usize {
    content[..offset].matches('\n').count() + 1
}

/// Where a key is set in `content`, as HCL or JSON, looking only from `start` to `end`.
pub fn find_key(content: &str, start: usize, end: usize, key: &str) -> Option<usize> {
    let text = &content[start..end];
    let names = [format!("\"{key}\""), key.to_string()];
    names.iter().find_map(|name| {
        text.match_indices(name.as_str())
            .find(|(index, _)| {
                let before = text[..*index].trim_end_matches([' ', '\t']);
                let after = text[index + name.len()..].trim_start();
                (before.is_empty() || before.ends_with(['\n', '{', ',']))
                    && after.starts_with(['=', ':'])
            })
            .map(|(index, _)| start + index)
    })
}

/// The line number in a parser's message, such as `line 3, column 5`.
pub fn line_in_message(message: &str) -> Option<usize> {
    let (_, rest) = message.split_once("line ")?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(message: &str, line: Option<usize>) -> Finding {
        Finding {
            message: message.to_string(),
            option: None,
            line,
        }
    }

    fn results() -> Results {
        Results {
            files: vec![
                FileResult {
                    path: "./a dir/x.tf".to_string(),
                    error: None,
                    connectors: vec![
                        ConnectorResult {
                            name: "good".to_string(),
                            class: Some("S3_SINK".to_string()),
                            ..ConnectorResult::default()
                        },
                        ConnectorResult {
                            name: "bad\u{1b}".to_string(),
                            class: Some("S3_SINK".to_string()),
                            line: Some(5),
                            errors: vec![finding("broken", Some(7))],
                            warnings: vec![finding("odd", None)],
                            ..ConnectorResult::default()
                        },
                        ConnectorResult {
                            name: "hidden".to_string(),
                            line: Some(20),
                            skipped: Some("it is a variable".to_string()),
                            ..ConnectorResult::default()
                        },
                    ],
                },
                FileResult {
                    path: "y.tf".to_string(),
                    error: Some(finding("line 3, column 1: bad", Some(3))),
                    connectors: vec![],
                },
            ],
        }
    }

    #[test]
    fn unreadable_files_always_fail_and_the_rest_only_in_strict_mode() {
        let mut results = results();
        let error = results.outcome(false).unwrap_err().to_string();
        assert!(error.contains("line 3"), "{error}");
        results.files.push(results.files[1].clone());
        let error = results.outcome(false).unwrap_err().to_string();
        assert!(error.contains("2 files could not be read"), "{error}");

        results.files.truncate(1);
        assert!(results.outcome(false).is_ok());
        let error = results.outcome(true).unwrap_err().to_string();
        assert!(
            error.contains("1 connector configuration(s) are invalid, 1 connector(s) could not"),
            "{error}"
        );
        results.files[0].connectors.truncate(1);
        assert!(results.outcome(true).is_ok());
    }

    #[test]
    fn text_shows_every_problem_and_no_control_characters() {
        let mut results = results();
        let text = results.render(Format::Text).unwrap();
        for part in [
            "./a dir/x.tf",
            "✅ good (S3_SINK)",
            "❌ bad\\u{1b} (S3_SINK)",
            "     line 7: broken",
            "⚠️  odd",
            "Not checked: it is a variable",
            "Checked 3 connector(s): 1 invalid, 1 not checked",
        ] {
            assert!(text.contains(part), "{part} not in {text}");
        }
        assert!(!text.contains('\u{1b}'));
        // It is the error that the command ends with.
        assert!(!text.contains("y.tf"));
        results.files.push(results.files[1].clone());
        assert_eq!(results.text().matches("y.tf").count(), 2);
    }

    #[test]
    fn json_and_sarif_have_the_same_problems() {
        let results = results();
        let json: Value = serde_json::from_str(&results.render(Format::Json).unwrap()).unwrap();
        assert_eq!(json["valid"], false);
        assert_eq!(json["summary"]["invalid"], 1);
        assert_eq!(json["summary"]["unreadable"], 1);
        assert_eq!(json["files"][0]["connectors"][1]["errors"][0]["line"], 7);

        let sarif: Value = serde_json::from_str(&results.render(Format::Sarif).unwrap()).unwrap();
        let found = sarif["runs"][0]["results"].as_array().unwrap();
        let summary: Vec<(&str, u64)> = found
            .iter()
            .map(|result| {
                let place = &result["locations"][0]["physicalLocation"];
                (
                    result["ruleId"].as_str().unwrap(),
                    place["region"]["startLine"].as_u64().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                ("invalid-configuration", 7),
                ("suspicious-configuration", 1),
                ("not-checked", 20),
                ("unreadable-file", 3),
            ]
        );
        let place = &found[0]["locations"][0]["physicalLocation"];
        assert_eq!(place["artifactLocation"]["uri"], "a%20dir/x.tf");
    }

    #[test]
    fn messages_are_matched_to_options() {
        let options: Vec<String> = [
            "topic",
            "tasks.max",
            "tasks.maxx",
            "transforms.a.type",
            "AVRO",
        ]
        .map(String::from)
        .to_vec();
        for (message, expected) in [
            (
                "'tasks.maxx' is not a documented option of X; did you mean 'tasks.max'?",
                Some("tasks.maxx"),
            ),
            ("Missing required configuration: topics", None),
            (
                "transforms.a.type: unknown class 'x'",
                Some("transforms.a.type"),
            ),
            ("transforms.a.type.", Some("transforms.a.type")),
            (
                "Invalid value 'AVRO' for field 'topic'. Valid",
                Some("topic"),
            ),
        ] {
            assert_eq!(option_in(message, options.iter()), expected, "{message}");
        }
    }

    #[test]
    fn keys_are_found_in_hcl_and_json() {
        let hcl = "x {\n  # name = 1\n  \"a.b\" = \"name\"\n  name = 2\n}\n";
        let line = |content: &str, key: &str| {
            find_key(content, 0, content.len(), key).map(|at| line_at(content, at))
        };
        assert_eq!(line(hcl, "a.b"), Some(3));
        assert_eq!(line(hcl, "name"), Some(4));
        assert_eq!(line(hcl, "nam"), None);
        assert_eq!(line("{\"name\": \"a\",\n\"b\": 1}", "b"), Some(2));
        assert_eq!(line_in_message("line 12, column 3: x"), Some(12));
        assert_eq!(
            line_in_message("expected value at line 4 column 1"),
            Some(4)
        );
        assert_eq!(line_in_message("no place"), None);
    }
}
