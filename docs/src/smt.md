# Transforms and Predicates

`validate` checks Single Message Transforms (SMTs) and predicates on both platforms.

**Errors**

- An alias in `transforms` or `predicates` without a `type`, listed twice, or empty
- An unknown class in the Apache Kafka packages, which is almost always a typo
- A missing or wrong suffix, such as `ReplaceField` instead of `ReplaceField$Value`
- A missing required property, or a value that the transform does not accept
- A `predicate` that is not listed in `predicates`, or a `negate` that is not a boolean

**Warnings**

- Properties for an alias that is not listed, and properties the transform does not have. Kafka Connect
  ignores both
- `Filter` without a predicate, which drops every record
- `negate` without a predicate
- Classes the tool does not know, such as your own transforms. Their properties are not checked

## Confluent Cloud

Confluent Cloud has further rules, which are errors too:

- At most 10 transforms for each connector
- `RegexRouter` and `ByLogicalTableRouter` are not supported. For sinks that support it, the error suggests
  `TopicRegexRouter`
- Some aliases are reserved, such as `unwrap` on the CDC sources

Some transforms only work with some connectors, and the documentation does not say which. These give a
warning.
