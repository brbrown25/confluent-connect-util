//! Reads Terraform's JSON syntax (`.tf.json`) into the same structure as HCL.

use crate::error::ConnectUtilError;
use hcl::{Block, Body, Expression, Identifier, Object, ObjectKey};
use serde_json::{Map, Value};

/// Parses the parts of a `.tf.json` file that can contain connectors: resources, modules and
/// locals.
pub fn parse(content: &str) -> Result<Body, ConnectUtilError> {
    let value: Value = serde_json::from_str(content).map_err(|error| {
        ConnectUtilError::Config(format!("Failed to parse Terraform file: {error}"))
    })?;
    let mut body = Body::builder();
    for root in objects(&value) {
        for resource in root.get("resource").into_iter().flat_map(objects) {
            for (kind, named) in resource {
                for (name, content) in objects(named).flat_map(Map::iter) {
                    for content in objects(content) {
                        body = body.add_block(block("resource", &[kind, name], content));
                    }
                }
            }
        }
        for (name, content) in root
            .get("module")
            .into_iter()
            .flat_map(objects)
            .flat_map(Map::iter)
        {
            for content in objects(content) {
                body = body.add_block(block("module", &[name], content));
            }
        }
        for content in root.get("locals").into_iter().flat_map(objects) {
            body = body.add_block(block("locals", &[], content));
        }
    }
    Ok(body.build())
}

/// Terraform accepts a list of objects wherever it accepts one.
fn objects(value: &Value) -> impl Iterator<Item = &Map<String, Value>> {
    let several = value.as_array().into_iter().flatten();
    value
        .as_object()
        .into_iter()
        .chain(several.filter_map(Value::as_object))
}

fn block(kind: &str, labels: &[&String], content: &Map<String, Value>) -> Block {
    let mut block = Block::builder(Identifier::sanitized(kind));
    for label in labels {
        block = block.add_label(label.as_str());
    }
    for (key, value) in content {
        // JSON does not tell blocks from attributes, so go by the names that resources use.
        let is_block = kind == "resource"
            && ["environment", "kafka_cluster", "lifecycle", "offsets"].contains(&key.as_str());
        if is_block {
            for content in objects(value) {
                block = block.add_block(self::block(key, &[], content));
            }
        } else {
            block = block.add_attribute((Identifier::sanitized(key), expression(value)));
        }
    }
    block.build()
}

fn expression(value: &Value) -> Expression {
    match value {
        Value::Null => Expression::Null,
        Value::Bool(value) => Expression::Bool(*value),
        Value::Number(number) => match number.as_i64() {
            Some(whole) => Expression::from(whole),
            None => Expression::String(number.to_string()),
        },
        Value::String(text) => reference(text).unwrap_or_else(|| Expression::from(text.as_str())),
        Value::Array(items) => Expression::Array(items.iter().map(expression).collect()),
        Value::Object(map) => Expression::Object(
            map.iter()
                .map(|(key, value)| {
                    let key = ObjectKey::Expression(Expression::from(key.as_str()));
                    (key, expression(value))
                })
                .collect::<Object<_, _>>(),
        ),
    }
}

/// The expression in a string that is only `${...}`.
fn reference(text: &str) -> Option<Expression> {
    let inner = text.strip_prefix("${")?.strip_suffix('}')?;
    inner.parse().ok()
}
