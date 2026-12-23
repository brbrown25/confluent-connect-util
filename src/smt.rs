//! Validation of Single Message Transforms (SMTs) and their predicates.
//!
//! Works on the flat `transforms.*` / `predicates.*` properties that Kafka Connect uses, so the same
//! rules cover Confluent Cloud Terraform and self-managed connector JSON.

use crate::types::{ConnectorType, Platform};
use crate::validation::{is_unresolved, Report};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Maximum number of transforms Confluent Cloud accepts on one connector.
const CLOUD_MAX_TRANSFORMS: usize = 10;

const KAFKA: &str = "org.apache.kafka.connect.transforms.";
const CONFLUENT: &str = "io.confluent.connect.transforms.";
const TOPIC_REGEX_ROUTER: &str = "io.confluent.connect.cloud.transforms.TopicRegexRouter";

const BOOLEAN: &[&str] = &["true", "false"];

/// One property of a transform or predicate.
struct Prop {
    name: &'static str,
    required: bool,
    /// Accepted values; empty means any value.
    values: &'static [&'static str],
}

// These helpers only run at compile time, which coverage tools cannot see.
#[cfg(not(tarpaulin_include))]
const fn req(name: &'static str) -> Prop {
    one_of(name, true, &[])
}

#[cfg(not(tarpaulin_include))]
const fn opt(name: &'static str) -> Prop {
    one_of(name, false, &[])
}

#[cfg(not(tarpaulin_include))]
const fn one_of(name: &'static str, required: bool, values: &'static [&'static str]) -> Prop {
    Prop {
        name,
        required,
        values,
    }
}

const REPLACE_NULL: Prop = one_of("replace.null.with.default", false, BOOLEAN);

struct Plugin {
    /// Class name without a `$Key` / `$Value` suffix.
    class: &'static str,
    /// Nested classes, one of which has to be named. Empty if the class is used directly.
    variants: &'static [&'static str],
    /// `None` when the properties are not modelled, in which case they are not checked.
    props: Option<&'static [Prop]>,
}

const KEY_VALUE: &[&str] = &["Key", "Value"];
const CASES: &[&str] = &[
    "LOWER_HYPHEN",
    "LOWER_UNDERSCORE",
    "LOWER_CAMEL",
    "UPPER_CAMEL",
    "UPPER_UNDERSCORE",
];

macro_rules! plugin {
    ($class:expr, $variants:expr, [$($prop:expr),* $(,)?]) => {
        Plugin { class: $class, variants: $variants, props: Some(&[$($prop),*]) }
    };
    ($class:expr, $variants:expr, unchecked) => {
        Plugin { class: $class, variants: $variants, props: None }
    };
}

/// Transforms whose class names are known. Anything else is reported as a warning, not an error,
/// because both platforms accept custom transforms.
static TRANSFORMS: &[Plugin] = &[
    plugin!(
        "org.apache.kafka.connect.transforms.Cast",
        KEY_VALUE,
        [req("spec"), REPLACE_NULL]
    ),
    plugin!(
        "org.apache.kafka.connect.transforms.DropHeaders",
        &[],
        [req("headers")]
    ),
    plugin!(
        "org.apache.kafka.connect.transforms.ExtractField",
        KEY_VALUE,
        [
            req("field"),
            one_of("field.syntax.version", false, &["V1", "V2"]),
            REPLACE_NULL
        ]
    ),
    plugin!("org.apache.kafka.connect.transforms.Filter", &[], []),
    plugin!(
        "org.apache.kafka.connect.transforms.Flatten",
        KEY_VALUE,
        [opt("delimiter")]
    ),
    plugin!(
        "org.apache.kafka.connect.transforms.HeaderFrom",
        KEY_VALUE,
        [
            req("fields"),
            req("headers"),
            one_of("operation", true, &["move", "copy"]),
            REPLACE_NULL
        ]
    ),
    plugin!(
        "org.apache.kafka.connect.transforms.HoistField",
        KEY_VALUE,
        [req("field")]
    ),
    plugin!(
        "org.apache.kafka.connect.transforms.InsertField",
        KEY_VALUE,
        [
            opt("offset.field"),
            opt("partition.field"),
            opt("static.field"),
            opt("static.value"),
            opt("timestamp.field"),
            opt("topic.field"),
            REPLACE_NULL
        ]
    ),
    plugin!(
        "org.apache.kafka.connect.transforms.InsertHeader",
        &[],
        [req("header"), req("value.literal")]
    ),
    plugin!(
        "org.apache.kafka.connect.transforms.MaskField",
        KEY_VALUE,
        [req("fields"), opt("replacement"), REPLACE_NULL]
    ),
    plugin!(
        "org.apache.kafka.connect.transforms.RegexRouter",
        &[],
        [req("regex"), req("replacement")]
    ),
    plugin!(
        "org.apache.kafka.connect.transforms.ReplaceField",
        KEY_VALUE,
        [opt("exclude"), opt("include"), opt("renames"), REPLACE_NULL]
    ),
    plugin!(
        "org.apache.kafka.connect.transforms.SetSchemaMetadata",
        KEY_VALUE,
        [opt("schema.name"), opt("schema.version"), REPLACE_NULL]
    ),
    plugin!(
        "org.apache.kafka.connect.transforms.TimestampConverter",
        KEY_VALUE,
        [
            one_of(
                "target.type",
                true,
                &["string", "unix", "Date", "Time", "Timestamp"]
            ),
            opt("field"),
            opt("format"),
            one_of(
                "unix.precision",
                false,
                &["seconds", "milliseconds", "microseconds", "nanoseconds"]
            ),
            REPLACE_NULL
        ]
    ),
    plugin!(
        "org.apache.kafka.connect.transforms.TimestampRouter",
        &[],
        [opt("timestamp.format"), opt("topic.format")]
    ),
    plugin!(
        "org.apache.kafka.connect.transforms.ValueToKey",
        &[],
        [req("fields"), REPLACE_NULL]
    ),
    plugin!(
        "io.confluent.connect.transforms.Drop",
        KEY_VALUE,
        [one_of(
            "schema.behavior",
            false,
            &["nullify", "retain", "validate", "force_optional"]
        )]
    ),
    plugin!(
        "io.confluent.connect.transforms.ExtractTopic",
        &["Key", "Value", "Header"],
        [
            opt("field"),
            one_of("field.format", false, &["JSON_PATH", "PLAIN"]),
            one_of("skip.missing.or.null", false, BOOLEAN)
        ]
    ),
    plugin!(
        "io.confluent.connect.transforms.Filter",
        KEY_VALUE,
        [
            req("filter.condition"),
            one_of("filter.type", true, &["include", "exclude"]),
            one_of(
                "missing.or.null.behavior",
                false,
                &["fail", "include", "exclude"]
            )
        ]
    ),
    plugin!(
        "io.confluent.connect.transforms.Flatten",
        KEY_VALUE,
        [
            opt("delimiter"),
            one_of("behaviour.on.nested.map", false, &["FAIL", "INCLUDE"])
        ]
    ),
    plugin!(
        "io.confluent.connect.transforms.GzipDecompress",
        KEY_VALUE,
        unchecked
    ),
    plugin!(
        "io.confluent.connect.transforms.MessageTimestampRouter",
        &[],
        [
            opt("topic.format"),
            opt("message.timestamp.format"),
            opt("topic.timestamp.format"),
            req("message.timestamp.keys")
        ]
    ),
    plugin!(
        "io.confluent.connect.transforms.ReplaceField",
        KEY_VALUE,
        [
            opt("exclude"),
            opt("include"),
            opt("renames"),
            opt("delimiter"),
            REPLACE_NULL
        ]
    ),
    plugin!(
        "io.confluent.connect.transforms.TombstoneHandler",
        &[],
        [one_of("behavior", false, &["ignore", "warn", "fail"])]
    ),
    plugin!(TOPIC_REGEX_ROUTER, &[], [req("regex"), req("replacement")]),
    plugin!(
        "com.github.jcustenborder.kafka.connect.transform.common.ChangeTopicCase",
        &[],
        [one_of("from", true, CASES), one_of("to", true, CASES)]
    ),
    plugin!(
        "com.github.jcustenborder.kafka.connect.transform.common.ExtractTimestamp",
        KEY_VALUE,
        [req("field.name")]
    ),
    plugin!(
        "com.clickhouse.kafka.connect.transforms.KeyToValue",
        &[],
        unchecked
    ),
    plugin!(
        "io.debezium.transforms.ByLogicalTableRouter",
        &[],
        unchecked
    ),
    plugin!(
        "io.debezium.transforms.ExtractNewRecordState",
        &[],
        unchecked
    ),
    plugin!(
        "io.debezium.transforms.ExtractChangedRecordState",
        &[],
        unchecked
    ),
    plugin!("io.debezium.transforms.HeaderToValue", &[], unchecked),
    plugin!("io.debezium.transforms.TimezoneConverter", &[], unchecked),
    plugin!(
        "io.debezium.transforms.ToLogicalTopicRouter",
        &[],
        unchecked
    ),
    plugin!("io.debezium.transforms.outbox.EventRouter", &[], unchecked),
];

static PREDICATES: &[Plugin] = &[
    plugin!(
        "org.apache.kafka.connect.transforms.predicates.HasHeaderKey",
        &[],
        [req("name")]
    ),
    plugin!(
        "org.apache.kafka.connect.transforms.predicates.RecordIsTombstone",
        &[],
        []
    ),
    plugin!(
        "org.apache.kafka.connect.transforms.predicates.TopicNameMatches",
        &[],
        [req("pattern")]
    ),
];

/// Aliases that Confluent Cloud's own connector templates already use.
/// <https://docs.confluent.io/cloud/current/connectors/single-message-transforms.html>
fn reserved_alias(connector_class: &str) -> Option<&'static str> {
    match connector_class {
        "S3_SINK" | "HttpSink" => Some("requireTimestampTransform"),
        "BigQuerySink" => Some("requireMapTransform"),
        "SqlServerCdcSource"
        | "SqlServerCdcSourceV2"
        | "MongoDbCdcSource"
        | "MySqlCdcSource"
        | "MySqlCdcSourceV2"
        | "PostgresCdcSource"
        | "PostgresCdcSourceV2" => Some("unwrap"),
        _ => None,
    }
}

/// Sinks on which Confluent Cloud supports `TopicRegexRouter`.
const TOPIC_REGEX_ROUTER_SINKS: &[&str] = &[
    "ElasticsearchSink",
    "ElasticsearchSinkV2",
    "OpenSearchSink",
    "PostgresSink",
    "AlloyDbSink",
    "MicrosoftSqlServerSink",
    "MySqlSink",
    "OracleDatabaseSink",
];

/// The connector a set of transforms is attached to.
pub struct SmtContext<'a> {
    pub platform: Platform,
    pub connector_class: &'a str,
    /// `None` when the connector itself is not in the catalog.
    pub connector_type: Option<&'a ConnectorType>,
}

/// Checks every `transforms.*` and `predicates.*` property in `config`.
pub fn validate(config: &HashMap<String, String>, context: &SmtContext, report: &mut Report) {
    let transforms = Group::collect("transforms", config, report);
    let predicates = Group::collect("predicates", config, report);

    for alias in &predicates.aliases {
        if let Some(class) = predicates.class_of(alias, report) {
            check_plugin(PREDICATES, &predicates, alias, &class, &[], report);
        }
    }

    for alias in &transforms.aliases {
        check_predicate_reference(&transforms, &predicates, alias, report);
        if let Some(class) = transforms.class_of(alias, report) {
            check_plugin(
                TRANSFORMS,
                &transforms,
                alias,
                &class,
                &["predicate", "negate"],
                report,
            );
            if class == format!("{KAFKA}Filter") && transforms.get(alias, "predicate").is_none() {
                report.warning(format!(
                    "transforms.{alias}: Filter has no predicate, so it drops every record"
                ));
            }
            match context.platform {
                Platform::Cloud => check_cloud_support(alias, &class, context, report),
                Platform::Oss if class.starts_with("io.confluent.connect.cloud.") => {
                    report.error(format!(
                        "transforms.{alias}.type: '{class}' is only available in Confluent Cloud"
                    ))
                }
                Platform::Oss => {}
            }
        }
    }

    if context.platform == Platform::Cloud {
        if transforms.aliases.len() > CLOUD_MAX_TRANSFORMS {
            report.error(format!(
                "{} transforms configured; Confluent Cloud allows at most {CLOUD_MAX_TRANSFORMS} per connector",
                transforms.aliases.len()
            ));
        }
        if let Some(reserved) = reserved_alias(context.connector_class) {
            if transforms.aliases.iter().any(|alias| alias == reserved) {
                report.error(format!(
                    "transforms: alias '{reserved}' is reserved by {}; use another name",
                    context.connector_class
                ));
            }
        }
    }
}

/// The `transforms` or `predicates` half of a configuration.
struct Group {
    prefix: &'static str,
    aliases: Vec<String>,
    /// alias -> property -> value
    props: BTreeMap<String, BTreeMap<String, String>>,
}

impl Group {
    fn collect(
        prefix: &'static str,
        config: &HashMap<String, String>,
        report: &mut Report,
    ) -> Group {
        let list = config.get(prefix).map(String::as_str);
        let list_unresolved = list.is_some_and(is_unresolved);

        let mut aliases: Vec<String> = Vec::new();
        if list_unresolved {
            report.warning(format!(
                "{prefix}: list is not a literal value, so it was not checked"
            ));
        } else {
            for alias in list.unwrap_or_default().split(',').map(str::trim) {
                if alias.is_empty() {
                    // `transforms = ""` is a valid way to configure none.
                    if list.is_some_and(|l| !l.trim().is_empty()) {
                        report.error(format!("{prefix}: list contains an empty alias"));
                    }
                } else if aliases.iter().any(|seen| seen == alias) {
                    report.error(format!("{prefix}: duplicate alias '{alias}'"));
                } else {
                    aliases.push(alias.to_string());
                }
            }
        }

        let mut props: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        let mut unlisted = BTreeSet::new();
        for (key, value) in config {
            let Some(rest) = key
                .strip_prefix(prefix)
                .and_then(|rest| rest.strip_prefix('.'))
            else {
                continue;
            };
            // Aliases may themselves contain dots, so prefer the longest listed match.
            let listed = aliases
                .iter()
                .filter(|alias| {
                    rest.strip_prefix(alias.as_str())
                        .is_some_and(|tail| tail.starts_with('.'))
                })
                .max_by_key(|alias| alias.len());
            match listed {
                Some(alias) => {
                    props
                        .entry(alias.clone())
                        .or_default()
                        .insert(rest[alias.len() + 1..].to_string(), value.clone());
                }
                None => {
                    unlisted.insert(rest.split('.').next().unwrap_or(rest).to_string());
                }
            }
        }
        if !list_unresolved {
            for alias in unlisted {
                report.warning(format!(
                    "{prefix}.{alias}.*: '{alias}' is not listed in '{prefix}', so these properties are ignored"
                ));
            }
        }

        Group {
            prefix,
            aliases,
            props,
        }
    }

    fn get(&self, alias: &str, prop: &str) -> Option<&str> {
        self.props.get(alias)?.get(prop).map(String::as_str)
    }

    /// The plugin class of `alias`, or `None` if it is missing (reported) or not a literal.
    fn class_of(&self, alias: &str, report: &mut Report) -> Option<String> {
        match self.get(alias, "type").map(str::trim) {
            None | Some("") => {
                report.error(format!(
                    "{}.{alias}.type: missing; every alias in '{}' needs a type",
                    self.prefix, self.prefix
                ));
                None
            }
            Some(class) if is_unresolved(class) => None,
            Some(class) => Some(class.to_string()),
        }
    }
}

fn check_plugin(
    known: &[Plugin],
    group: &Group,
    alias: &str,
    class: &str,
    common_props: &[&str],
    report: &mut Report,
) {
    let path = format!("{}.{alias}", group.prefix);
    // Terraform needs no escape for a lone `$`, but `$$Value` is a common slip.
    let (base, variant) = match class.split_once('$') {
        Some((base, variant)) => (base, Some(variant)),
        None => (class, None),
    };

    let Some(plugin) = known.iter().find(|plugin| plugin.class == base) else {
        // The Apache Kafka packages are closed sets, so an unknown name there is a typo.
        if base.starts_with(KAFKA) {
            report.error(format!("{path}.type: unknown class '{class}'"));
        } else {
            report.warning(format!(
                "{path}.type: '{class}' is not a known class, so its properties were not checked"
            ));
        }
        return;
    };

    let variant_ok = match variant {
        None => plugin.variants.is_empty(),
        Some(variant) => plugin.variants.contains(&variant),
    };
    if !variant_ok {
        report.error(if plugin.variants.is_empty() {
            format!("{path}.type: '{class}' should be '{base}'")
        } else {
            let options: Vec<String> = plugin
                .variants
                .iter()
                .map(|variant| format!("'{base}${variant}'"))
                .collect();
            format!(
                "{path}.type: '{class}' should be one of {}",
                options.join(", ")
            )
        });
    }

    let Some(props) = plugin.props else { return };
    for prop in props {
        match group.get(alias, prop.name) {
            None if prop.required => report.error(format!(
                "{path}.{}: missing; required by {}",
                prop.name,
                short_name(base)
            )),
            Some(value)
                if !prop.values.is_empty()
                    && !is_unresolved(value)
                    && !accepts(prop, value, base.starts_with(KAFKA)) =>
            {
                report.error(format!(
                    "{path}.{}: invalid value '{value}'. Valid values: {}",
                    prop.name,
                    prop.values.join(", ")
                ))
            }
            _ => {}
        }
    }
    for name in group.props.get(alias).into_iter().flat_map(|p| p.keys()) {
        if name != "type"
            && !common_props.contains(&name.as_str())
            && !props.iter().any(|prop| prop.name == name)
        {
            report.warning(format!(
                "{path}.{name}: not a property of {}, so it is ignored",
                short_name(base)
            ));
        }
    }
}

/// Apache Kafka compares enumerated values exactly; booleans are always case-insensitive.
fn accepts(prop: &Prop, value: &str, exact: bool) -> bool {
    prop.values.iter().any(|accepted| {
        if exact && prop.values != BOOLEAN {
            *accepted == value
        } else {
            accepted.eq_ignore_ascii_case(value)
        }
    })
}

fn check_predicate_reference(
    transforms: &Group,
    predicates: &Group,
    alias: &str,
    report: &mut Report,
) {
    let predicate = transforms.get(alias, "predicate");
    if let Some(name) = predicate {
        if !is_unresolved(name) && !predicates.aliases.iter().any(|p| p == name.trim()) {
            report.error(format!(
                "transforms.{alias}.predicate: '{name}' is not listed in 'predicates'"
            ));
        }
    }
    if let Some(negate) = transforms.get(alias, "negate") {
        if !is_unresolved(negate) && !BOOLEAN.iter().any(|b| b.eq_ignore_ascii_case(negate)) {
            report.error(format!(
                "transforms.{alias}.negate: invalid value '{negate}'. Valid values: true, false"
            ));
        }
        if predicate.is_none() {
            report.warning(format!(
                "transforms.{alias}.negate: has no effect without a predicate"
            ));
        }
    }
}

fn check_cloud_support(alias: &str, class: &str, context: &SmtContext, report: &mut Report) {
    let base = class.split('$').next().unwrap_or(class);
    if base == format!("{KAFKA}RegexRouter") {
        let hint = match context.connector_type {
            Some(ConnectorType::Sink)
                if !TOPIC_REGEX_ROUTER_SINKS.contains(&context.connector_class) =>
            {
                String::new()
            }
            _ => format!("; use '{TOPIC_REGEX_ROUTER}'"),
        };
        report.error(format!(
            "transforms.{alias}.type: RegexRouter is not supported in Confluent Cloud{hint}"
        ));
        return;
    }
    if base == "io.debezium.transforms.ByLogicalTableRouter" {
        report.error(format!(
            "transforms.{alias}.type: ByLogicalTableRouter is not supported in Confluent Cloud"
        ));
        return;
    }

    // Confluent documents these only as unsupported on "certain" connectors, without saying which.
    let doubtful = match context.connector_type {
        Some(ConnectorType::Sink) => {
            base == format!("{KAFKA}TimestampRouter")
                || base == format!("{CONFLUENT}MessageTimestampRouter")
                || base == format!("{CONFLUENT}ExtractTopic")
                || (base == TOPIC_REGEX_ROUTER
                    && !TOPIC_REGEX_ROUTER_SINKS.contains(&context.connector_class))
        }
        Some(ConnectorType::Source) => {
            base == format!("{KAFKA}ValueToKey") || class == format!("{KAFKA}HoistField$Value")
        }
        None => false,
    };
    if doubtful {
        report.warning(format!(
            "transforms.{alias}.type: some Confluent Cloud connectors do not support {}; check the docs for {}",
            short_name(base),
            context.connector_class
        ));
    }
}

fn short_name(class: &str) -> &str {
    class.rsplit('.').next().unwrap_or(class)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(
        platform: Platform,
        class: &str,
        connector_type: ConnectorType,
        props: &[(&str, &str)],
    ) -> Report {
        let config = props
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let mut report = Report::default();
        validate(
            &config,
            &SmtContext {
                platform,
                connector_class: class,
                connector_type: Some(&connector_type),
            },
            &mut report,
        );
        report
    }

    fn oss(props: &[(&str, &str)]) -> Report {
        check(Platform::Oss, "x.Connector", ConnectorType::Source, props)
    }

    fn assert_clean(report: &Report) {
        assert_eq!(report.errors, Vec::<String>::new());
        assert_eq!(report.warnings, Vec::<String>::new());
    }

    fn assert_one_error(report: &Report, text: &str) {
        assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
        assert!(report.errors[0].contains(text), "{:?}", report.errors);
    }

    #[test]
    fn accepts_config_without_transforms() {
        assert_clean(&oss(&[("topics", "a")]));
        assert_clean(&oss(&[("transforms", "")]));
    }

    #[test]
    fn accepts_chain_with_predicate() {
        assert_clean(&oss(&[
            ("transforms", "mask, drop"),
            (
                "transforms.mask.type",
                "org.apache.kafka.connect.transforms.MaskField$Value",
            ),
            ("transforms.mask.fields", "ssn"),
            (
                "transforms.drop.type",
                "org.apache.kafka.connect.transforms.Filter",
            ),
            ("transforms.drop.predicate", "isNull"),
            ("transforms.drop.negate", "false"),
            ("predicates", "isNull"),
            (
                "predicates.isNull.type",
                "org.apache.kafka.connect.transforms.predicates.RecordIsTombstone",
            ),
        ]));
    }

    #[test]
    fn rejects_missing_type() {
        assert_one_error(&oss(&[("transforms", "a")]), "transforms.a.type: missing");
    }

    #[test]
    fn rejects_duplicate_and_empty_aliases() {
        let report = oss(&[
            ("transforms", "a,,a"),
            (
                "transforms.a.type",
                "org.apache.kafka.connect.transforms.Flatten$Key",
            ),
        ]);
        assert_eq!(report.errors.len(), 2, "{:?}", report.errors);
    }

    #[test]
    fn rejects_missing_key_or_value_suffix() {
        assert_one_error(
            &oss(&[
                ("transforms", "a"),
                (
                    "transforms.a.type",
                    "org.apache.kafka.connect.transforms.Flatten",
                ),
            ]),
            "Flatten$Value",
        );
    }

    #[test]
    fn rejects_suffix_on_plain_class() {
        assert_one_error(
            &oss(&[
                ("transforms", "a"),
                (
                    "transforms.a.type",
                    "org.apache.kafka.connect.transforms.ValueToKey$Value",
                ),
                ("transforms.a.fields", "id"),
            ]),
            "should be 'org.apache.kafka.connect.transforms.ValueToKey'",
        );
    }

    #[test]
    fn rejects_typo_in_kafka_package_but_only_warns_on_custom_class() {
        assert_one_error(
            &oss(&[
                ("transforms", "a"),
                (
                    "transforms.a.type",
                    "org.apache.kafka.connect.transforms.InsertFeild$Value",
                ),
            ]),
            "unknown class",
        );
        let custom = oss(&[
            ("transforms", "a"),
            ("transforms.a.type", "com.example.Custom"),
        ]);
        assert!(custom.errors.is_empty());
        assert_eq!(custom.warnings.len(), 1);
    }

    #[test]
    fn checks_required_valid_and_unknown_properties() {
        let report = oss(&[
            ("transforms", "a"),
            (
                "transforms.a.type",
                "org.apache.kafka.connect.transforms.HeaderFrom$Value",
            ),
            ("transforms.a.fields", "x"),
            ("transforms.a.operation", "rename"),
            ("transforms.a.colour", "red"),
        ]);
        assert_eq!(report.errors.len(), 2, "{:?}", report.errors);
        assert!(report.errors.iter().any(|e| e.contains("a.headers")));
        assert!(report.errors.iter().any(|e| e.contains("'rename'")));
        assert_eq!(report.warnings.len(), 1);
        assert!(report.warnings[0].contains("colour"));
    }

    #[test]
    fn rejects_unknown_predicate_reference() {
        assert_one_error(
            &oss(&[
                ("transforms", "a"),
                (
                    "transforms.a.type",
                    "org.apache.kafka.connect.transforms.Filter",
                ),
                ("transforms.a.predicate", "nope"),
            ]),
            "'nope' is not listed",
        );
    }

    #[test]
    fn checks_predicate_properties() {
        assert_one_error(
            &oss(&[
                ("predicates", "p"),
                (
                    "predicates.p.type",
                    "org.apache.kafka.connect.transforms.predicates.TopicNameMatches",
                ),
            ]),
            "predicates.p.pattern: missing",
        );
    }

    #[test]
    fn warns_on_unlisted_alias_and_unconditional_filter() {
        let report = oss(&[
            ("transforms", "a"),
            (
                "transforms.a.type",
                "org.apache.kafka.connect.transforms.Filter",
            ),
            ("transforms.b.type", "x"),
        ]);
        assert!(report.errors.is_empty());
        assert_eq!(report.warnings.len(), 2, "{:?}", report.warnings);
    }

    #[test]
    fn supports_aliases_containing_dots() {
        assert_clean(&oss(&[
            ("transforms", "a.b"),
            (
                "transforms.a.b.type",
                "org.apache.kafka.connect.transforms.HoistField$Key",
            ),
            ("transforms.a.b.field", "f"),
        ]));
    }

    #[test]
    fn skips_values_that_are_not_literals() {
        let report = oss(&[
            ("transforms", "${var.transforms}"),
            ("transforms.a.type", "x"),
        ]);
        assert!(report.errors.is_empty());
        assert_clean(&oss(&[
            ("transforms", "a"),
            ("transforms.a.type", "${var.smt_type}"),
        ]));
    }

    #[test]
    fn regex_router_is_oss_only_and_topic_regex_router_is_cloud_only() {
        let with = |class: &'static str| {
            [
                ("transforms", "a"),
                ("transforms.a.type", class),
                ("transforms.a.regex", "x(.*)"),
                ("transforms.a.replacement", "$1"),
            ]
        };
        let kafka = with("org.apache.kafka.connect.transforms.RegexRouter");
        let cloud = with(TOPIC_REGEX_ROUTER);
        assert_clean(&oss(&kafka));
        assert_one_error(&oss(&cloud), "only available in Confluent Cloud");
        assert_one_error(
            &check(
                Platform::Cloud,
                "DatagenSource",
                ConnectorType::Source,
                &kafka,
            ),
            "TopicRegexRouter",
        );
        assert_clean(&check(
            Platform::Cloud,
            "PostgresSink",
            ConnectorType::Sink,
            &cloud,
        ));
        let doubtful = check(Platform::Cloud, "S3_SINK", ConnectorType::Sink, &cloud);
        assert!(doubtful.errors.is_empty());
        assert_eq!(doubtful.warnings.len(), 1);
    }

    #[test]
    fn enforces_cloud_limits() {
        let aliases: Vec<String> = (0..11).map(|i| format!("t{i}")).collect();
        let mut props = vec![("transforms".to_string(), aliases.join(","))];
        for alias in &aliases {
            props.push((
                format!("transforms.{alias}.type"),
                "org.apache.kafka.connect.transforms.Flatten$Value".to_string(),
            ));
        }
        let props: Vec<(&str, &str)> = props
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_one_error(
            &check(
                Platform::Cloud,
                "DatagenSource",
                ConnectorType::Source,
                &props,
            ),
            "at most 10",
        );
        assert_clean(&oss(&props));
    }

    #[test]
    fn rejects_reserved_cloud_alias() {
        let props = [
            ("transforms", "unwrap"),
            (
                "transforms.unwrap.type",
                "io.debezium.transforms.ExtractNewRecordState",
            ),
        ];
        assert_one_error(
            &check(
                Platform::Cloud,
                "PostgresCdcSourceV2",
                ConnectorType::Source,
                &props,
            ),
            "reserved",
        );
        assert_clean(&oss(&props));
    }

    #[test]
    fn boolean_properties_ignore_case_but_kafka_enums_do_not() {
        let cast = |value: &str| {
            oss(&[
                ("transforms", "a"),
                (
                    "transforms.a.type",
                    "org.apache.kafka.connect.transforms.Cast$Value",
                ),
                ("transforms.a.spec", "string"),
                ("transforms.a.replace.null.with.default", value),
            ])
        };
        assert_clean(&cast("TRUE"));
        assert_one_error(&cast("yes"), "'yes'");
        assert_one_error(
            &oss(&[
                ("transforms", "a"),
                (
                    "transforms.a.type",
                    "org.apache.kafka.connect.transforms.TimestampConverter$Value",
                ),
                ("transforms.a.target.type", "timestamp"),
            ]),
            "'timestamp'",
        );
    }

    #[test]
    fn checks_negate() {
        let report = oss(&[
            ("transforms", "a"),
            (
                "transforms.a.type",
                "org.apache.kafka.connect.transforms.Flatten$Value",
            ),
            ("transforms.a.negate", "maybe"),
        ]);
        assert_one_error(&report, "transforms.a.negate: invalid value 'maybe'");
        assert_eq!(report.warnings.len(), 1);
        assert!(report.warnings[0].contains("no effect without a predicate"));
    }

    #[test]
    fn regex_router_error_only_suggests_an_alternative_that_works() {
        let props = [
            ("transforms", "a"),
            (
                "transforms.a.type",
                "org.apache.kafka.connect.transforms.RegexRouter",
            ),
            ("transforms.a.regex", "x"),
            ("transforms.a.replacement", "y"),
        ];
        let cloud = |class| check(Platform::Cloud, class, ConnectorType::Sink, &props);
        assert_one_error(&cloud("PostgresSink"), "TopicRegexRouter");
        let unsupported = cloud("S3_SINK");
        assert_one_error(&unsupported, "RegexRouter is not supported");
        assert!(!unsupported.errors[0].contains("TopicRegexRouter"));
    }

    #[test]
    fn rejects_logical_table_router_in_cloud() {
        let props = [
            ("transforms", "a"),
            (
                "transforms.a.type",
                "io.debezium.transforms.ByLogicalTableRouter",
            ),
        ];
        assert_one_error(
            &check(
                Platform::Cloud,
                "MySqlCdcSourceV2",
                ConnectorType::Source,
                &props,
            ),
            "ByLogicalTableRouter is not supported",
        );
        assert_clean(&oss(&props));
    }

    #[test]
    fn unknown_connector_type_skips_direction_specific_warnings() {
        let config = HashMap::from([
            ("transforms".to_string(), "a".to_string()),
            (
                "transforms.a.type".to_string(),
                "org.apache.kafka.connect.transforms.TimestampRouter".to_string(),
            ),
        ]);
        let mut report = Report::default();
        let context = SmtContext {
            platform: Platform::Cloud,
            connector_class: "Unknown",
            connector_type: None,
        };
        validate(&config, &context, &mut report);
        assert_clean(&report);
    }
}
