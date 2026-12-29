//! JSON configuration for self-managed Kafka Connect workers.

use crate::error::ConnectUtilError;
use crate::types::{ConfigField, ConnectorConfig, ConnectorDefinition, ConnectorType};
use crate::validation::{is_unresolved, Report};
use serde_json::{Map, Value};
use std::collections::HashMap;

/// Generates the body for `POST /connectors` on a Connect worker. Without topics, a sink gets a
/// placeholder for them. `settings` replace the generated values.
pub fn generate(
    name: &str,
    connector: &ConnectorDefinition,
    topics: &[String],
    settings: &[(String, String)],
) -> Result<String, ConnectUtilError> {
    let mut config = Map::new();
    let mut set = |key: &str, value: String| {
        // `connector.class` and friends come first and are not overwritten by the option loop.
        config.entry(key).or_insert(Value::String(value));
    };
    set("connector.class", connector.connector_class.clone());
    set("tasks.max", "1".to_string());
    if connector.connector_type == ConnectorType::Sink {
        set(
            "topics",
            if topics.is_empty() {
                placeholder("topics")
            } else {
                topics.join(",")
            },
        );
    }
    for field in &connector.required_configs {
        if field.name != "name" {
            set(&field.name, placeholder_for(field));
        }
    }

    for (key, value) in settings {
        config.insert(key.clone(), Value::String(value.clone()));
    }

    let mut body = Map::new();
    body.insert("name".to_string(), Value::String(name.to_string()));
    body.insert("config".to_string(), Value::Object(config));
    Ok(serde_json::to_string_pretty(&Value::Object(body))? + "\n")
}

/// The default of a field, or a marker for the user to replace.
pub fn placeholder_for(field: &ConfigField) -> String {
    field
        .default_value
        .clone()
        .unwrap_or_else(|| placeholder(&field.name))
}

fn placeholder(key: &str) -> String {
    format!(
        "<REPLACE_WITH_{}>",
        key.replace(['.', '-'], "_").to_ascii_uppercase()
    )
}

/// Reads connector configurations from JSON. Accepts the REST API body (`{"name", "config"}`), a
/// bare config object, or an array of either.
pub fn parse(json: &str) -> Result<Vec<ConnectorConfig>, ConnectUtilError> {
    let value: Value = serde_json::from_str(json)
        .map_err(|e| ConnectUtilError::Config(format!("Failed to parse connector JSON: {e}")))?;
    match value {
        Value::Array(items) => items.iter().map(parse_connector).collect(),
        value => Ok(vec![parse_connector(&value)?]),
    }
}

fn parse_connector(value: &Value) -> Result<ConnectorConfig, ConnectUtilError> {
    let object = value.as_object().ok_or_else(|| {
        ConnectUtilError::Config("Expected a JSON object with a connector configuration".into())
    })?;
    let settings = match object.get("config") {
        Some(config) => config
            .as_object()
            .ok_or_else(|| ConnectUtilError::Config("'config' must be a JSON object".into()))?,
        None => object,
    };

    let mut config = HashMap::new();
    for (key, value) in settings {
        let value = match value {
            Value::String(text) => text.clone(),
            Value::Bool(_) | Value::Number(_) => value.to_string(),
            Value::Null => continue,
            Value::Array(_) | Value::Object(_) => {
                return Err(ConnectUtilError::Config(format!(
                    "'{key}' must be a string, number or boolean"
                )))
            }
        };
        config.insert(key.clone(), value);
    }
    if let Some(name) = object.get("name").and_then(Value::as_str) {
        config
            .entry("name".to_string())
            .or_insert_with(|| name.to_string());
    }

    let connector_class = config.get("connector.class").cloned().ok_or_else(|| {
        ConnectUtilError::Config("Missing 'connector.class' in connector configuration".into())
    })?;
    Ok(ConnectorConfig {
        name: config.get("name").cloned().unwrap_or_default(),
        connector_class,
        config,
        sensitive_config: HashMap::new(),
    })
}

/// Checks the settings that the Connect framework itself defines for every connector.
pub fn validate_framework(
    config: &HashMap<String, String>,
    connector_type: Option<&ConnectorType>,
    report: &mut Report,
) {
    if config.get("name").is_none_or(|name| name.trim().is_empty()) {
        report.error("Missing required configuration: name");
    }
    if let Some(tasks) = config.get("tasks.max") {
        if !is_unresolved(tasks) && !tasks.trim().parse::<u32>().is_ok_and(|n| n > 0) {
            report.error(format!(
                "Invalid value '{tasks}' for field 'tasks.max'. It must be a positive integer"
            ));
        }
    }
    if let Some(tolerance) = config.get("errors.tolerance") {
        if !is_unresolved(tolerance) && !["none", "all"].contains(&tolerance.as_str()) {
            report.error(format!(
                "Invalid value '{tolerance}' for field 'errors.tolerance'. Valid values: none, all"
            ));
        }
    }
    if connector_type == Some(&ConnectorType::Sink) {
        let set = |key: &str| config.get(key).is_some_and(|v| !v.trim().is_empty());
        match (set("topics"), set("topics.regex")) {
            (false, false) => {
                report.error("Missing required configuration: topics (or topics.regex)")
            }
            (true, true) => report.error("Set only one of 'topics' and 'topics.regex'"),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Platform;

    #[test]
    fn topics_are_joined_or_left_as_a_placeholder() {
        let class = "io.confluent.connect.jdbc.JdbcSinkConnector";
        let sink = ConnectorDefinition::get_platform_connector(Platform::Oss, class).unwrap();
        let topics = |topics: &[String]| {
            let configs = parse(&generate("a", &sink, topics, &[]).unwrap()).unwrap();
            configs[0].config["topics"].clone()
        };
        assert_eq!(topics(&["a".to_string(), "b".to_string()]), "a,b");
        assert_eq!(topics(&[]), "<REPLACE_WITH_TOPICS>");
    }

    fn framework(connector_type: ConnectorType, props: &[(&str, &str)]) -> Vec<String> {
        let config = props
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let mut report = Report::default();
        validate_framework(&config, Some(&connector_type), &mut report);
        report.errors
    }

    #[test]
    fn parses_rest_body_bare_config_and_array() {
        let rest = r#"{"name": "a", "config": {"connector.class": "x.Y", "tasks.max": 2, "ssl": true, "none": null}}"#;
        let bare = r#"{"name": "b", "connector.class": "x.Y"}"#;

        let parsed = parse(rest).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name, "a");
        assert_eq!(parsed[0].config["name"], "a");
        assert_eq!(parsed[0].config["tasks.max"], "2");
        assert_eq!(parsed[0].config["ssl"], "true");
        assert!(!parsed[0].config.contains_key("none"));

        let parsed = parse(&format!("[{rest}, {bare}]")).unwrap();
        assert_eq!(parsed[1].name, "b");
        assert_eq!(parsed[1].connector_class, "x.Y");
    }

    #[test]
    fn generated_configuration_is_valid_for_every_connector() {
        for connector in ConnectorDefinition::get_platform_connectors(Platform::Oss) {
            let class = &connector.connector_class;
            let parsed = parse(&generate("my-connector", &connector, &[], &[]).unwrap()).unwrap();
            assert_eq!(parsed[0].name, "my-connector");
            assert_eq!(&parsed[0].connector_class, class);

            let mut report = Report::default();
            let config = &parsed[0].config;
            validate_framework(config, Some(&connector.connector_type), &mut report);
            assert_eq!(report.errors, Vec::<String>::new(), "{class}");
            assert!(!connector
                .option_errors(config)
                .iter()
                .any(|error| error.starts_with("Missing")));
        }
    }

    #[test]
    fn rejects_malformed_input() {
        for (json, message) in [
            ("{", "Failed to parse"),
            ("[1]", "Expected a JSON object"),
            (r#"{"config": 1}"#, "'config' must be"),
            (r#"{"name": "a"}"#, "Missing 'connector.class'"),
            (r#"{"connector.class": ["x"]}"#, "must be a string"),
        ] {
            let error = parse(json).unwrap_err().to_string();
            assert!(error.contains(message), "{json}: {error}");
        }
    }

    #[test]
    fn checks_framework_settings() {
        assert_eq!(
            framework(ConnectorType::Source, &[("name", "a")]),
            Vec::<String>::new()
        );
        assert_eq!(
            framework(
                ConnectorType::Sink,
                &[("name", "a"), ("topics.regex", "x.*"), ("tasks.max", "3")]
            ),
            Vec::<String>::new()
        );
        // No name, bad tasks.max, bad tolerance, and both topic settings.
        let errors = framework(
            ConnectorType::Sink,
            &[
                ("topics", "a"),
                ("topics.regex", "b"),
                ("tasks.max", "0"),
                ("errors.tolerance", "some"),
            ],
        );
        assert_eq!(errors.len(), 4, "{errors:?}");
        assert_eq!(framework(ConnectorType::Sink, &[("name", "a")]).len(), 1);
    }
}
