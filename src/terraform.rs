use crate::error::ConnectUtilError;
use crate::types::{
    ConnectorDefinition, ConnectorType, DataFormat, Platform, TerraformConfigOptions,
    TerraformExtras,
};
use crate::{connectors::catalog_entry, kafka_connect::placeholder_for};
use hcl::{
    expr::TraversalOperator, Block, Body, Expression, FuncCall, Identifier, Object, ObjectKey,
    Traversal, Variable,
};

/// Terraform generator for creating connector configurations
pub struct TerraformGenerator;

impl TerraformGenerator {
    /// Generate a Terraform configuration for a connector, with placeholders to fill in
    pub fn generate_connector_config(
        &self,
        options: TerraformConfigOptions,
    ) -> Result<String, ConnectUtilError> {
        self.generate_with_extras(options, &TerraformExtras::default())
    }

    /// Generate a Terraform configuration for a connector, with additions
    pub fn generate_with_extras(
        &self,
        options: TerraformConfigOptions,
        extras: &TerraformExtras,
    ) -> Result<String, ConnectUtilError> {
        let resource_name = terraform_name(&options.connector_name);

        // Build config_sensitive map as Expression::Object
        let mut config_sensitive_obj = Object::new();
        for sensitive_config in Self::sensitive_configs_to_emit(&options.connector) {
            let value = if extras.standalone {
                var(&terraform_name(sensitive_config))
            } else {
                Expression::String("<REPLACE_WITH_ACTUAL_VALUE>".to_string())
            };
            config_sensitive_obj.insert(Self::make_object_key(sensitive_config), value);
        }

        // Build config_nonsensitive map as Expression::Object
        let mut config_nonsensitive_obj = Object::new();
        config_nonsensitive_obj.insert(
            Self::make_object_key("connector.class"),
            Expression::String(options.connector.connector_class.clone()),
        );
        config_nonsensitive_obj.insert(
            Self::make_object_key("name"),
            Expression::String(options.connector_name.clone()),
        );
        config_nonsensitive_obj.insert(
            Self::make_object_key("kafka.auth.mode"),
            Expression::String("SERVICE_ACCOUNT".to_string()),
        );
        config_nonsensitive_obj.insert(
            Self::make_object_key("kafka.service.account.id"),
            var("service_account_id"),
        );
        config_nonsensitive_obj.insert(
            Self::make_object_key("kafka.deployment.type"),
            Expression::String("DEDICATED".to_string()),
        );

        // Add topics configuration - handle connector-specific patterns
        if options.topics.is_empty() {
            if options.connector.connector_type == ConnectorType::Sink {
                if Self::documents(&options.connector, "topics") {
                    config_nonsensitive_obj.insert(
                        Self::make_object_key("topics"),
                        Expression::String("<REPLACE_WITH_TOPIC_NAME>".to_string()),
                    );
                }
            } else if Self::documents(&options.connector, "topic.prefix") {
                config_nonsensitive_obj.insert(
                    Self::make_object_key("topic.prefix"),
                    Expression::String("<REPLACE_WITH_TOPIC_PREFIX>".to_string()),
                );
            }
        } else {
            // Check if this connector uses topic.prefix (like PostgreSQL CDC Source V2)
            if Self::documents(&options.connector, "topic.prefix") {
                config_nonsensitive_obj.insert(
                    Self::make_object_key("topic.prefix"),
                    Expression::String("<REPLACE_WITH_TOPIC_PREFIX>".to_string()),
                );
            }

            // Add topics field with join() to flatten array as comma-separated string
            let topic_values: Vec<Expression> = options
                .topics
                .iter()
                .map(|t| Expression::String(t.clone()))
                .collect();
            let join_expr = Expression::FuncCall(Box::new(hcl::FuncCall {
                name: Identifier::new("join")
                    .map_err(|e| {
                        ConnectUtilError::Terraform(format!("Invalid function name 'join': {}", e))
                    })?
                    .into(),
                args: vec![
                    Expression::String(",".to_string()),
                    Expression::Array(topic_values),
                ],
                expand_final: false,
            }));
            config_nonsensitive_obj.insert(Self::make_object_key("topics"), join_expr);
        }

        // Add connector-specific configurations
        Self::add_connector_specific_config_to_object(
            &mut config_nonsensitive_obj,
            &options.connector,
            &options,
        )?;
        // Drop any connector-specific option the catalog does not document.
        let undocumented: Vec<ObjectKey> = config_nonsensitive_obj
            .iter()
            .filter_map(|(key, _)| {
                let name = match key {
                    ObjectKey::Identifier(ident) => ident.to_string(),
                    ObjectKey::Expression(Expression::String(value)) => value.clone(),
                    _ => return None,
                };
                let standard = [
                    "connector.class",
                    "name",
                    "kafka.auth.mode",
                    "kafka.deployment.type",
                ];
                if standard.contains(&name.as_str()) || Self::documents(&options.connector, &name) {
                    None
                } else {
                    Some(key.clone())
                }
            })
            .collect();
        for key in undocumented {
            config_nonsensitive_obj.remove(&key);
        }

        // Fill in whatever else the connector requires
        for field in &options.connector.required_configs {
            let key = Self::make_object_key(&field.name);
            if !config_nonsensitive_obj.contains_key(&key) && field.name != "tasks.max" {
                config_nonsensitive_obj.insert(key, Expression::String(placeholder_for(field)));
            }
        }

        // Data formats: the chosen one, else the documented default or a placeholder
        for (name, chosen) in [
            ("input.data.format", &options.input_data_format),
            ("output.data.format", &options.output_data_format),
        ] {
            if let Some(field) = options.connector.option(name) {
                let value = match chosen {
                    Some(format) => format.to_terraform_value().to_string(),
                    None => placeholder_for(field),
                };
                config_nonsensitive_obj
                    .insert(Self::make_object_key(name), Expression::String(value));
            }
        }
        config_nonsensitive_obj.insert(
            Self::make_object_key("tasks.max"),
            Expression::String("1".to_string()),
        );

        for (name, value) in &extras.settings {
            let map = if options.connector.sensitive_configs.contains(name) {
                &mut config_sensitive_obj
            } else {
                &mut config_nonsensitive_obj
            };
            map.insert(Self::make_object_key(name), setting_value(value));
        }

        let mut body = Body::builder();
        if extras.standalone {
            let secrets: Vec<String> = config_sensitive_obj
                .values()
                .filter_map(variable_name)
                .collect();
            for block in standalone_blocks(&secrets) {
                body = body.add_block(block);
            }
        }

        // Attributes that Confluent Cloud sets by itself
        let ignored = [
            "kafka.deployment.type",
            "kafka.max.partition.validation.disable",
            "kafka.max.partition.validation.enable",
            "kafka.max.partition.validation",
        ]
        .map(|name| {
            Traversal::builder(Variable::unchecked("config_nonsensitive"))
                .index(name)
                .build()
                .into()
        });
        let resource_block = Block::builder("resource")
            .add_label("confluent_connector")
            .add_label(resource_name)
            .add_attribute(("status", var("status")))
            .add_block(
                Block::builder("environment")
                    .add_attribute(("id", var("environment_id")))
                    .build(),
            )
            .add_block(
                Block::builder("kafka_cluster")
                    .add_attribute((
                        "id",
                        Traversal::builder(Variable::unchecked("var"))
                            .attr("kafka_cluster")
                            .attr("id")
                            .build(),
                    ))
                    .build(),
            )
            .add_attribute(("config_sensitive", Expression::Object(config_sensitive_obj)))
            .add_attribute((
                "config_nonsensitive",
                Expression::Object(config_nonsensitive_obj),
            ))
            .add_block(
                Block::builder("lifecycle")
                    .add_attribute(("ignore_changes", Expression::Array(ignored.to_vec())))
                    .build(),
            )
            .build();

        let body = body.add_block(resource_block).build();

        // Serialize to HCL string
        let hcl_string = hcl::to_string(&body)
            .map_err(|e| ConnectUtilError::Terraform(format!("Failed to serialize HCL: {}", e)))?;

        Ok(hcl_string)
    }

    /// True when the connector's catalog documents the option.
    fn documents(connector: &ConnectorDefinition, name: &str) -> bool {
        connector
            .required_configs
            .iter()
            .chain(&connector.optional_configs)
            .any(|field| field.name == name)
    }

    /// Connectors have many optional secrets (TLS keys, alternative credentials). For connectors in
    /// the catalog, emit the ones the documented examples use. Some examples leave out the password,
    /// in which case the one that belongs to the user name is emitted.
    fn sensitive_configs_to_emit(connector: &ConnectorDefinition) -> Vec<&String> {
        let examples = catalog_entry(Platform::Cloud, &connector.connector_class)
            .map(|entry| &entry.example_configs)
            .filter(|examples| !examples.is_empty());
        let Some(examples) = examples else {
            return connector.sensitive_configs.iter().collect();
        };
        // The generated configuration uses a service account instead of an API key.
        let secrets = || {
            connector
                .sensitive_configs
                .iter()
                .filter(|name| !name.starts_with("kafka.api."))
        };
        let in_examples: Vec<&String> = secrets().filter(|name| examples.contains(name)).collect();
        // Connectors with an `auth.type` do not authenticate unless it is set.
        if !in_examples.is_empty() || connector.option("auth.type").is_some() {
            return in_examples;
        }
        let user_names = |prefix: &str| [format!("{prefix}.user"), format!("{prefix}.username")];
        let prefix = secrets().find_map(|name| {
            name.strip_suffix(".password").filter(|prefix| {
                user_names(prefix)
                    .iter()
                    .any(|user| connector.option(user).is_some())
            })
        });
        secrets()
            .filter(|name| match prefix {
                Some(prefix) => {
                    **name == format!("{prefix}.password") || user_names(prefix).contains(name)
                }
                None => name.as_str() == "snowflake.private.key",
            })
            .collect()
    }

    /// Convert DataFormat to Expression for use in HCL
    fn data_format_to_expression(format: &DataFormat) -> Expression {
        // DataFormat::to_terraform_value() returns a string like "local.schema_formats.avro"
        // We need to convert this to a Traversal expression
        let terraform_value = format.to_terraform_value();
        // Parse the terraform value (e.g., "local.schema_formats.avro" -> Traversal)
        let parts: Vec<&str> = terraform_value.split('.').collect();
        if parts.len() >= 2 {
            if let Ok(var) = Variable::new(parts[0]) {
                let mut traversal = Traversal::builder(var);
                for part in parts.iter().skip(1) {
                    traversal = traversal.attr(*part);
                }
                Expression::Traversal(Box::new(traversal.build()))
            } else {
                // Fallback to string if parsing fails
                Expression::String(terraform_value.to_string())
            }
        } else {
            Expression::String(terraform_value.to_string())
        }
    }

    /// Helper to create ObjectKey from string
    pub(crate) fn make_object_key(s: &str) -> ObjectKey {
        if s.contains('.') {
            ObjectKey::Expression(Expression::String(s.to_string()))
        } else {
            ObjectKey::Identifier(Identifier::new(s).unwrap_or_else(|_| {
                // Fallback to Expression if identifier creation fails
                Identifier::sanitized(s)
            }))
        }
    }

    /// Add connector-specific configuration to the config object
    pub(crate) fn add_connector_specific_config_to_object(
        config_obj: &mut Object<ObjectKey, Expression>,
        connector_def: &ConnectorDefinition,
        options: &TerraformConfigOptions,
    ) -> Result<(), ConnectUtilError> {
        match connector_def.name.as_str() {
            "PostgresCdcSourceV2" => {
                config_obj.insert(
                    Self::make_object_key("database.hostname"),
                    Expression::String("<REPLACE_WITH_DATABASE_HOST>".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("database.port"),
                    Expression::String("5432".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("database.user"),
                    Expression::String("<REPLACE_WITH_DATABASE_USER>".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("database.dbname"),
                    Expression::String("<REPLACE_WITH_DATABASE_NAME>".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("database.sslmode"),
                    Expression::String("require".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("publication.name"),
                    Expression::String("dbz_publication".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("publication.autocreate.mode"),
                    Expression::String("filtered".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("snapshot.mode"),
                    Expression::String("initial".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("tombstones.on.delete"),
                    Expression::String("true".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("plugin.name"),
                    Expression::String("pgoutput".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("slot.name"),
                    Expression::String("dbz".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("poll.interval.ms"),
                    Expression::String("1000".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("max.batch.size"),
                    Expression::String("1000".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("event.processing.failure.handling.mode"),
                    Expression::String("fail".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("heartbeat.interval.ms"),
                    Expression::String("0".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("provide.transaction.metadata"),
                    Expression::String("false".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("decimal.handling.mode"),
                    Expression::String("precise".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("binary.handling.mode"),
                    Expression::String("bytes".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("time.precision.mode"),
                    Expression::String("adaptive".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("cleanup.policy"),
                    Expression::String("delete".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("hstore.handling.mode"),
                    Expression::String("json".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("interval.handling.mode"),
                    Expression::String("numeric".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("schema.refresh.mode"),
                    Expression::String("columns_diff".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("after.state.only"),
                    Expression::String("false".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("output.key.format"),
                    Self::data_format_to_expression(&DataFormat::Avro),
                );
            }
            "MySqlCdcSourceV2" => {
                config_obj.insert(
                    Self::make_object_key("database.server.name"),
                    Expression::String("<REPLACE_WITH_SERVER_NAME>".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("database.ssl.mode"),
                    Expression::String("preferred".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("snapshot.mode"),
                    Expression::String("initial".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("binlog.buffer.size"),
                    Expression::String("8192".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("max.batch.size"),
                    Expression::String("2048".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("max.queue.size"),
                    Expression::String("8192".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("poll.interval.ms"),
                    Expression::String("1000".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("connect.timeout.ms"),
                    Expression::String("30000".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("socket.timeout.ms"),
                    Expression::String("30000".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("heartbeat.interval.ms"),
                    Expression::String("0".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("provide.transaction.metadata"),
                    Expression::String("false".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("decimal.handling.mode"),
                    Expression::String("precise".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("bigint.unsigned.handling.mode"),
                    Expression::String("long".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("binary.handling.mode"),
                    Expression::String("bytes".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("time.precision.mode"),
                    Expression::String("adaptive_time_microseconds".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("cleanup.policy"),
                    Expression::String("delete".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("schema.refresh.mode"),
                    Expression::String("columns_diff".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("after.state.only"),
                    Expression::String("false".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("output.key.format"),
                    Self::data_format_to_expression(&DataFormat::Avro),
                );
            }
            "S3_SINK" => {
                config_obj.insert(
                    Self::make_object_key("s3.bucket.name"),
                    Expression::String("<REPLACE_WITH_BUCKET_NAME>".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("s3.wan.mode"),
                    Expression::String("false".to_string()),
                );
                let input_format = options
                    .input_data_format
                    .as_ref()
                    .unwrap_or(&DataFormat::Avro);
                config_obj.insert(
                    Self::make_object_key("input.data.format"),
                    Self::data_format_to_expression(input_format),
                );
                let output_format = options
                    .output_data_format
                    .as_ref()
                    .unwrap_or(&DataFormat::Parquet);
                config_obj.insert(
                    Self::make_object_key("output.data.format"),
                    Self::data_format_to_expression(output_format),
                );
                config_obj.insert(
                    Self::make_object_key("topics.dir"),
                    Expression::String("<REPLACE_WITH_TOPICS_DIR>".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("path.format"),
                    Expression::String("'effective_date'=YYYY-MM-dd".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("time.interval"),
                    Expression::String("HOURLY".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("rotate.schedule.interval.ms"),
                    Expression::String("3600000".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("rotate.interval.ms"),
                    Expression::String("3600000".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("flush.size"),
                    Expression::String("100000".to_string()),
                );
                // This codec only works with Parquet output
                if options.output_data_format == Some(DataFormat::Parquet) {
                    config_obj.insert(
                        Self::make_object_key("compression.codec"),
                        Expression::String("PARQUET - gzip".to_string()),
                    );
                    config_obj.insert(
                        Self::make_object_key("s3.compression.level"),
                        Expression::String("6".to_string()),
                    );
                }
                config_obj.insert(
                    Self::make_object_key("s3.part.size"),
                    Expression::String("5242880".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("kafka.max.partition.validation.disable"),
                    Expression::String("false".to_string()),
                );
            }
            // The second name in each pair is the current Confluent Cloud class
            "PostgreSQLSource" | "PostgresSource" => {
                config_obj.insert(
                    Self::make_object_key("connection.host"),
                    Expression::String("<REPLACE_WITH_DB_HOST>".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("connection.port"),
                    Expression::String("5432".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("connection.user"),
                    Expression::String("<REPLACE_WITH_DB_USER>".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("db.name"),
                    Expression::String("<REPLACE_WITH_DB_NAME>".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("ssl.mode"),
                    Expression::String("prefer".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("table.whitelist"),
                    Expression::String("<REPLACE_WITH_TABLE_LIST>".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("mode"),
                    Expression::String("timestamp".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("poll.interval.ms"),
                    Expression::String("5000".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("db.timezone"),
                    Expression::String("UTC".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("table.types"),
                    Expression::String("TABLE".to_string()),
                );
            }
            "PostgresSink" => {
                config_obj.insert(
                    Self::make_object_key("connection.host"),
                    Expression::String("<REPLACE_WITH_DB_HOST>".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("connection.port"),
                    Expression::String("5432".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("connection.user"),
                    Expression::String("<REPLACE_WITH_DB_USER>".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("db.name"),
                    Expression::String("<REPLACE_WITH_DB_NAME>".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("ssl.mode"),
                    Expression::String("prefer".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("insert.mode"),
                    Expression::String("UPSERT".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("table.name.format"),
                    Expression::String("<REPLACE_WITH_TABLE_FORMAT>".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("table.types"),
                    Expression::String("TABLE".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("db.timezone"),
                    Expression::String("UTC".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("pk.mode"),
                    Expression::String("record_value".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("pk.fields"),
                    Expression::String("<REPLACE_WITH_PK_FIELDS>".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("auto.create"),
                    Expression::String("false".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("auto.evolve"),
                    Expression::String("false".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("batch.sizes"),
                    Expression::String("5000".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("max.poll.records"),
                    Expression::String("2500".to_string()),
                );
            }
            "MySQLSource" | "MySqlSource" => {
                config_obj.insert(
                    Self::make_object_key("connection.host"),
                    Expression::String("<REPLACE_WITH_DB_HOST>".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("connection.port"),
                    Expression::String("3306".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("connection.user"),
                    Expression::String("<REPLACE_WITH_DB_USER>".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("db.name"),
                    Expression::String("<REPLACE_WITH_DB_NAME>".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("ssl.mode"),
                    Expression::String("preferred".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("table.whitelist"),
                    Expression::String("<REPLACE_WITH_TABLE_LIST>".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("mode"),
                    Expression::String("timestamp".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("poll.interval.ms"),
                    Expression::String("5000".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("db.timezone"),
                    Expression::String("UTC".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("table.types"),
                    Expression::String("TABLE".to_string()),
                );
            }
            "MySQLSink" | "MySqlSink" => {
                config_obj.insert(
                    Self::make_object_key("connection.host"),
                    Expression::String("<REPLACE_WITH_DB_HOST>".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("connection.port"),
                    Expression::String("3306".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("connection.user"),
                    Expression::String("<REPLACE_WITH_DB_USER>".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("db.name"),
                    Expression::String("<REPLACE_WITH_DB_NAME>".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("ssl.mode"),
                    Expression::String("preferred".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("insert.mode"),
                    Expression::String("UPSERT".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("table.name.format"),
                    Expression::String("<REPLACE_WITH_TABLE_FORMAT>".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("table.types"),
                    Expression::String("TABLE".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("db.timezone"),
                    Expression::String("UTC".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("pk.mode"),
                    Expression::String("record_value".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("pk.fields"),
                    Expression::String("<REPLACE_WITH_PK_FIELDS>".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("auto.create"),
                    Expression::String("false".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("auto.evolve"),
                    Expression::String("false".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("batch.sizes"),
                    Expression::String("5000".to_string()),
                );
                config_obj.insert(
                    Self::make_object_key("max.poll.records"),
                    Expression::String("2500".to_string()),
                );
            }
            _ => {
                // Generic configuration for unknown connectors - no-op
            }
        }
        Ok(())
    }
}

/// Turns any text into a valid Terraform name
fn terraform_name(text: &str) -> String {
    let name: String = text
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    if name.starts_with(|c: char| c.is_ascii_alphabetic()) {
        name
    } else {
        format!("c_{name}")
    }
}

/// `var.<name>`
fn var(name: &str) -> Expression {
    Traversal::builder(Variable::unchecked("var"))
        .attr(name)
        .build()
        .into()
}

/// The `<name>` of a plain `var.<name>`
fn variable_name(value: &Expression) -> Option<String> {
    let Expression::Traversal(traversal) = value else {
        return None;
    };
    match (&traversal.expr, traversal.operators.as_slice()) {
        (Expression::Variable(root), [TraversalOperator::GetAttr(name)])
            if root.as_str() == "var" =>
        {
            Some(name.to_string())
        }
        _ => None,
    }
}

/// A value from the command line: a reference to a variable or local, or else plain text
fn setting_value(value: &str) -> Expression {
    let is_reference = |expr: &Expression| match expr {
        Expression::Traversal(traversal) => match &traversal.expr {
            Expression::Variable(root) => ["var", "local"].contains(&root.as_str()),
            _ => false,
        },
        _ => false,
    };
    hcl::from_str::<Body>(&format!("value = {value}\n"))
        .ok()
        .and_then(|body| body.attributes().next().map(|attr| attr.expr().clone()))
        .filter(is_reference)
        .unwrap_or_else(|| Expression::String(value.to_string()))
}

/// The provider requirement and the variables that a generated connector refers to
fn standalone_blocks(secrets: &[String]) -> Vec<Block> {
    let string = || Expression::from(Variable::unchecked("string"));
    let provider = Expression::Object(Object::from([(
        ObjectKey::from(Identifier::unchecked("source")),
        Expression::from("confluentinc/confluent"),
    )]));
    let cluster = Object::from([(ObjectKey::from(Identifier::unchecked("id")), string())]);
    let variable = |name: &str, kind: Expression| {
        Block::builder("variable")
            .add_label(name)
            .add_attribute(("type", kind))
    };

    let mut blocks = vec![
        Block::builder("terraform")
            .add_block(
                Block::builder("required_providers")
                    .add_attribute(("confluent", provider))
                    .build(),
            )
            .build(),
        variable("status", string())
            .add_attribute(("default", "RUNNING"))
            .build(),
        variable("environment_id", string()).build(),
        variable(
            "kafka_cluster",
            FuncCall::builder("object").arg(cluster).build().into(),
        )
        .build(),
        variable("service_account_id", string()).build(),
    ];
    let mut declared: Vec<&String> = Vec::new();
    for secret in secrets {
        if !declared.contains(&secret) {
            declared.push(secret);
            blocks.push(
                variable(secret, string())
                    .add_attribute(("sensitive", true))
                    .build(),
            );
        }
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_are_generated() {
        for connector in ConnectorDefinition::get_all_connectors() {
            let terraform = generate(&connector.name, &[], [None, None]);
            assert!(terraform.contains("var.service_account_id"));
        }
        let secrets = |class: &str| {
            let connector = ConnectorDefinition::get_connector_by_name(class).unwrap();
            TerraformGenerator::sensitive_configs_to_emit(&connector)
                .into_iter()
                .cloned()
                .collect::<Vec<_>>()
        };
        assert_eq!(secrets("MySqlSink"), ["connection.password"]);
        assert_eq!(secrets("PostgresCdcSourceV2"), ["database.password"]);
        assert_eq!(secrets("MqttSource"), ["mqtt.password", "mqtt.username"]);
        assert_eq!(secrets("SnowflakeSink"), ["snowflake.private.key"]);
        assert_eq!(
            secrets("S3_SINK"),
            ["aws.access.key.id", "aws.secret.access.key"]
        );
        // No authentication by default
        assert!(secrets("HttpSink").is_empty());
    }

    #[test]
    fn standalone_output_declares_every_variable_it_uses() {
        for connector in ConnectorDefinition::get_all_connectors() {
            let terraform = TerraformGenerator
                .generate_with_extras(
                    TerraformConfigOptions {
                        connector_name: "1 name".to_string(),
                        connector: connector.clone(),
                        topics: vec![],
                        input_data_format: None,
                        output_data_format: None,
                    },
                    &TerraformExtras {
                        standalone: true,
                        ..TerraformExtras::default()
                    },
                )
                .unwrap();
            assert!(terraform.contains("\"confluent_connector\" \"c_1_name\""));
            assert!(!terraform.contains("<REPLACE_WITH_ACTUAL_VALUE>"));
            for reference in terraform.split("var.").skip(1) {
                let name: String = reference
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                assert!(
                    terraform.contains(&format!("variable \"{name}\"")),
                    "{} {name}",
                    connector.name
                );
            }
        }
    }

    #[test]
    fn only_variables_and_locals_become_references() {
        let text = |value: &str| hcl::format::to_string(&setting_value(value)).unwrap();
        for reference in ["var.a", "local.a.b", "var.list[0]"] {
            assert_eq!(text(reference), reference);
        }
        for literal in ["a", "1", "true", "file.path", "var.a + 1", "a\nb = 1", ""] {
            assert!(text(literal).starts_with('"'), "{literal}");
        }
    }

    fn generate(class: &str, topics: &[&str], formats: [Option<DataFormat>; 2]) -> String {
        let [input_data_format, output_data_format] = formats;
        TerraformGenerator
            .generate_connector_config(TerraformConfigOptions {
                connector_name: "a".to_string(),
                connector: ConnectorDefinition::get_connector_by_name(class).unwrap(),
                topics: topics.iter().map(|topic| topic.to_string()).collect(),
                input_data_format,
                output_data_format,
            })
            .unwrap()
    }

    #[test]
    fn answers_are_used_and_skipped_ones_become_placeholders() {
        let answered = generate(
            "S3_SINK",
            &["orders", "users"],
            [Some(DataFormat::Avro), Some(DataFormat::Parquet)],
        );
        for part in [
            "topics = join(\",\", [",
            "\"orders\"",
            "\"input.data.format\" = \"AVRO\"",
            "\"output.data.format\" = \"PARQUET\"",
            "\"compression.codec\" = \"PARQUET - gzip\"",
        ] {
            assert!(answered.contains(part), "{part} not in {answered}");
        }

        let skipped = generate("S3_SINK", &[], [None, None]);
        for part in [
            "topics = \"<REPLACE_WITH_TOPIC_NAME>\"",
            // The documented default
            "\"input.data.format\" = \"JSON\"",
            "\"output.data.format\" = \"<REPLACE_WITH_OUTPUT_DATA_FORMAT>\"",
        ] {
            assert!(skipped.contains(part), "{part} not in {skipped}");
        }
        assert!(!skipped.contains("compression.codec"));
    }

    #[test]
    fn data_formats_are_only_written_if_the_connector_has_them() {
        for connector in ConnectorDefinition::get_all_connectors() {
            let terraform = generate(&connector.name, &[], [None, None]);
            for name in ["input.data.format", "output.data.format"] {
                assert_eq!(
                    terraform.contains(&format!("\"{name}\" =")),
                    connector.option(name).is_some(),
                    "{} {name}",
                    connector.name
                );
            }
        }
    }
    use crate::types::{ConnectorDefinition, ConnectorType};

    fn create_test_connector() -> ConnectorDefinition {
        ConnectorDefinition {
            name: "PostgresSink".to_string(),
            display_name: "PostgreSQL Sink".to_string(),
            description: "PostgreSQL Sink Connector".to_string(),
            connector_class: "io.confluent.connect.jdbc.JdbcSinkConnector".to_string(),
            connector_type: ConnectorType::Sink,
            required_configs: vec![],
            optional_configs: vec![],
            sensitive_configs: vec!["password".to_string()],
        }
    }

    #[test]
    fn test_generate_connector_config() {
        let generator = TerraformGenerator;
        let connector = create_test_connector();

        let options = TerraformConfigOptions {
            connector_name: "test-connector".to_string(),
            connector,
            topics: vec!["test-topic".to_string()],
            input_data_format: None,
            output_data_format: None,
        };

        let result = generator.generate_connector_config(options);
        assert!(result.is_ok());

        let terraform = result.unwrap();
        assert!(terraform.contains("resource \"confluent_connector\" \"test_connector\""));
        assert!(terraform.contains("status = var.status"));
        assert!(terraform.contains("environment {"));
        assert!(terraform.contains("id = var.environment_id"));
        assert!(terraform.contains("kafka_cluster {"));
        assert!(terraform.contains("id = var.kafka_cluster.id"));
        assert!(terraform.contains("config_sensitive = {"));
        assert!(terraform.contains("config_nonsensitive = {"));
        assert!(terraform
            .contains("connector.class\" = \"io.confluent.connect.jdbc.JdbcSinkConnector\""));
        assert!(terraform.contains("lifecycle {"));
        assert!(terraform.contains("ignore_changes = ["));
    }

    #[test]
    fn test_generate_connector_config_production() {
        let generator = TerraformGenerator;
        let connector = create_test_connector();

        let options = TerraformConfigOptions {
            connector_name: "test-connector".to_string(),
            connector,
            topics: vec![],
            input_data_format: None,
            output_data_format: None,
        };

        let result = generator.generate_connector_config(options);
        assert!(result.is_ok());

        let terraform = result.unwrap();
        assert!(terraform.contains("resource \"confluent_connector\""));
        assert!(terraform.contains("status = var.status"));
        assert!(terraform.contains("environment {"));
        assert!(terraform.contains("kafka_cluster {"));
        assert!(terraform.contains("lifecycle {"));
    }

    #[test]
    fn test_add_connector_specific_config_postgres() {
        let mut config_obj = Object::new();
        let connector = ConnectorDefinition {
            name: "PostgresCdcSourceV2".to_string(),
            display_name: "PostgreSQL CDC Source V2".to_string(),
            description: "PostgreSQL CDC Source V2 Connector".to_string(),
            connector_class: "io.debezium.connector.postgresql.PostgresConnector".to_string(),
            connector_type: ConnectorType::Source,
            required_configs: vec![],
            optional_configs: vec![],
            sensitive_configs: vec![],
        };

        let options = TerraformConfigOptions {
            connector_name: "test".to_string(),
            connector: connector.clone(),
            topics: vec![],
            input_data_format: None,
            output_data_format: None,
        };
        let result = TerraformGenerator::add_connector_specific_config_to_object(
            &mut config_obj,
            &connector,
            &options,
        );
        assert!(result.is_ok());
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("database.hostname")));
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("database.port")));
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("plugin.name")));
    }

    #[test]
    fn test_add_connector_specific_config_mysql() {
        let mut config_obj = Object::new();
        let connector = ConnectorDefinition {
            name: "MySqlCdcSourceV2".to_string(),
            display_name: "MySQL CDC Source V2".to_string(),
            description: "MySQL CDC Source V2 Connector".to_string(),
            connector_class: "io.debezium.connector.mysql.MySqlConnector".to_string(),
            connector_type: ConnectorType::Source,
            required_configs: vec![],
            optional_configs: vec![],
            sensitive_configs: vec![],
        };

        let options = TerraformConfigOptions {
            connector_name: "test".to_string(),
            connector: connector.clone(),
            topics: vec![],
            input_data_format: None,
            output_data_format: None,
        };
        let result = TerraformGenerator::add_connector_specific_config_to_object(
            &mut config_obj,
            &connector,
            &options,
        );
        assert!(result.is_ok());
        assert!(
            config_obj.contains_key(&TerraformGenerator::make_object_key("database.server.name"))
        );
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("snapshot.mode")));
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("binlog.buffer.size")));
    }

    #[test]
    fn test_add_connector_specific_config_s3() {
        let mut config_obj = Object::new();
        let connector = ConnectorDefinition {
            name: "S3_SINK".to_string(),
            display_name: "S3 Sink".to_string(),
            description: "S3 Sink Connector".to_string(),
            connector_class: "io.confluent.connect.s3.S3SinkConnector".to_string(),
            connector_type: ConnectorType::Sink,
            required_configs: vec![],
            optional_configs: vec![],
            sensitive_configs: vec![],
        };

        let options = TerraformConfigOptions {
            connector_name: "test".to_string(),
            connector: connector.clone(),
            topics: vec![],
            input_data_format: None,
            output_data_format: None,
        };
        let result = TerraformGenerator::add_connector_specific_config_to_object(
            &mut config_obj,
            &connector,
            &options,
        );
        assert!(result.is_ok());
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("s3.bucket.name")));
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("s3.wan.mode")));
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("input.data.format")));
    }

    #[test]
    fn test_add_connector_specific_config_unknown() {
        let mut config_obj = Object::new();
        let connector = ConnectorDefinition {
            name: "UnknownConnector".to_string(),
            display_name: "Unknown Connector".to_string(),
            description: "Unknown Connector".to_string(),
            connector_class: "com.example.UnknownConnector".to_string(),
            connector_type: ConnectorType::Source,
            required_configs: vec![],
            optional_configs: vec![],
            sensitive_configs: vec![],
        };

        let options = TerraformConfigOptions {
            connector_name: "test".to_string(),
            connector: connector.clone(),
            topics: vec![],
            input_data_format: None,
            output_data_format: None,
        };
        let result = TerraformGenerator::add_connector_specific_config_to_object(
            &mut config_obj,
            &connector,
            &options,
        );
        assert!(result.is_ok());
        // Unknown connectors should not add any config
        assert!(config_obj.is_empty());
    }
}
