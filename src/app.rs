use crate::error::ConnectUtilError;
use crate::kafka_connect;
use crate::smt::{self, SmtContext};
use crate::terraform::TerraformGenerator;
use crate::types::{
    ConnectorConfig, ConnectorDefinition, ConnectorOptions, ConnectorType, DataFormat, Platform,
    TerraformConfigOptions, TerraformExtras,
};
use crate::validation::{is_unresolved, Report};
use dialoguer::{theme::ColorfulTheme, FuzzySelect, Input, Select};
use hcl::{expr::TraversalOperator, Body, Expression};
use std::collections::HashMap;
use std::io::{ErrorKind, Write};
use std::path::Path;

/// How many `merge` calls and locals to follow before giving up.
const MAX_EXPRESSION_DEPTH: usize = 16;

/// Connectors found in a Terraform file.
#[derive(Debug, Default)]
struct ParsedTerraform {
    connectors: Vec<ParsedConnector>,
    /// Name of each connector that could not be read, and why.
    skipped: Vec<(String, &'static str)>,
}

impl ParsedTerraform {
    fn skip(&mut self, name: String, reason: &'static str) {
        self.skipped.push((name, reason));
    }
}

#[derive(Debug)]
struct ParsedConnector {
    config: ConnectorConfig,
    /// Some settings are only known to Terraform, so absent ones cannot be reported as missing.
    partial: bool,
}

/// The settings of a map expression.
#[derive(Debug, Default)]
struct ConfigMap {
    values: HashMap<String, String>,
    partial: bool,
}

/// The values defined in `locals` blocks.
fn locals(body: &Body) -> HashMap<String, &Expression> {
    body.blocks()
        .filter(|block| block.identifier() == "locals")
        .flat_map(|block| block.body().attributes())
        .map(|attr| (attr.key().to_string(), attr.expr()))
        .collect()
}

/// Parses HCL. The error leaves out the source line, which can contain a secret.
fn parse_hcl(content: &str) -> Result<Body, ConnectUtilError> {
    hcl::from_str(content).map_err(|error| {
        let detail = match &error {
            hcl::Error::Parse(error) => {
                let location = error.location();
                format!(
                    "line {}, column {}: {}",
                    location.line(),
                    location.column(),
                    error.message()
                )
            }
            error => error.to_string(),
        };
        ConnectUtilError::Config(format!("Failed to parse Terraform file: {detail}"))
    })
}

/// Main application struct for the Connect Utility
#[derive(Debug, Default)]
pub struct ConnectUtilApp {
    platform: Platform,
    strict: bool,
}

impl ConnectUtilApp {
    /// Creates a new instance of ConnectUtilApp
    pub async fn new() -> Result<Self, ConnectUtilError> {
        Ok(Self::default())
    }

    /// Selects the connector catalog and the configuration format
    pub fn with_platform(mut self, platform: Platform) -> Self {
        self.platform = platform;
        self
    }

    /// Makes `validate_connector` fail when a configuration has errors
    pub fn with_strict(mut self, strict: bool) -> Self {
        self.strict = strict;
        self
    }

    /// Non-interactive version for testing and programmatic use
    /// Generates Terraform configuration without user prompts
    pub fn generate_terraform_non_interactive(
        &self,
        options: ConnectorOptions,
    ) -> Result<String, ConnectUtilError> {
        // Validate required options
        let connector_name = options.name.ok_or_else(|| {
            ConnectUtilError::Config(
                "Connector name is required for non-interactive mode".to_string(),
            )
        })?;

        // Get connector type from options or default to Source
        let connector_type = ConnectorType::Source; // Default for non-interactive
        let available_connectors = ConnectorDefinition::get_connectors_by_type(&connector_type);
        let selected_connector = available_connectors
            .first()
            .ok_or_else(|| ConnectUtilError::Config("No connectors available".to_string()))?;

        // Get topics - empty for non-interactive mode
        let topics = vec![];

        // Generate Terraform configuration
        let terraform_options = TerraformConfigOptions {
            connector_name,
            connector: selected_connector.clone(),
            topics,
            input_data_format: None,
            output_data_format: None,
        };

        let generator = TerraformGenerator;
        generator.generate_connector_config(terraform_options)
    }

    /// Writes a starting configuration. Asks for whatever `options` leaves open, unless it names the
    /// connector.
    pub async fn generate(&mut self, options: ConnectorOptions) -> Result<(), ConnectUtilError> {
        // Check this first, so that nobody answers every question in vain.
        if let Some(path) = &options.output {
            if !options.force && Path::new(path).exists() {
                return Err(file_exists(path));
            }
        }

        let (output_path, force) = (options.output.clone(), options.force);
        let options = match options.connector {
            Some(_) => options,
            None => self.ask_for_options(options)?,
        };
        let output = self.render(options)?;

        // Only the configuration goes to stdout, so that it can be redirected to a file.
        match output_path {
            Some(path) => {
                write_file(&path, &output, force)?;
                println!("✅ Configuration written to: {path}");
            }
            None => print!("{output}"),
        }
        Ok(())
    }

    /// Generates the configuration for the connector named in `options`
    pub fn render(&self, options: ConnectorOptions) -> Result<String, ConnectUtilError> {
        let missing = |what: &str| ConnectUtilError::Config(format!("{what} is required"));
        let name = options.name.ok_or_else(|| missing("The connector name"))?;
        let class = options.connector.ok_or_else(|| missing("A connector"))?;
        let connector = ConnectorDefinition::get_platform_connector(self.platform, &class)
            .ok_or_else(|| {
                ConnectUtilError::Config(match self.platform {
                    Platform::Cloud => unknown_connector_message(&class),
                    Platform::Oss => format!("Unknown connector: {class}"),
                })
            })?;

        let topics = parse_topics(&options.topics.join(",")).map_err(ConnectUtilError::Config)?;
        if !topics.is_empty() && !self.takes_topics(&connector) {
            return Err(ConnectUtilError::Config(format!(
                "{class} does not have a 'topics' option"
            )));
        }
        for (direction, format) in [
            ("input", &options.input_format),
            ("output", &options.output_format),
        ] {
            let option = format!("{direction}.data.format");
            if format.is_some()
                && (self.platform == Platform::Oss || connector.option(&option).is_none())
            {
                return Err(ConnectUtilError::Config(format!(
                    "{class} does not have an '{option}' option"
                )));
            }
        }
        check_settings(&connector, &options.settings)?;

        match self.platform {
            Platform::Cloud => TerraformGenerator.generate_with_extras(
                TerraformConfigOptions {
                    connector_name: name,
                    connector,
                    topics,
                    input_data_format: options.input_format,
                    output_data_format: options.output_format,
                },
                &TerraformExtras {
                    settings: options.settings,
                    standalone: options.standalone,
                },
            ),
            Platform::Oss if options.standalone => Err(ConnectUtilError::Config(
                "--standalone only applies to Terraform".to_string(),
            )),
            Platform::Oss => kafka_connect::generate(&name, &connector, &topics, &options.settings),
        }
    }

    fn takes_topics(&self, connector: &ConnectorDefinition) -> bool {
        match self.platform {
            Platform::Cloud => connector.option("topics").is_some(),
            Platform::Oss => connector.connector_type == ConnectorType::Sink,
        }
    }

    /// Asks for the connector, and for everything else that was not given on the command line
    #[cfg(not(tarpaulin_include))]
    fn ask_for_options(
        &self,
        mut options: ConnectorOptions,
    ) -> Result<ConnectorOptions, ConnectUtilError> {
        eprintln!("🚀 Welcome to the Kafka Connect configuration generator!");
        eprintln!();

        if options.name.is_none() {
            let name: String = Input::with_theme(&ColorfulTheme::default())
                .with_prompt("Enter connector name")
                .interact()
                .map_err(|e| {
                    ConnectUtilError::Config(format!("Failed to get connector name: {}", e))
                })?;
            options.name = Some(name);
        }

        let connector_type = Select::with_theme(&ColorfulTheme::default())
            .with_prompt("Select connector type")
            .items(["Source", "Sink"])
            .interact()
            .map_err(|e| {
                ConnectUtilError::Config(format!("Failed to select connector type: {}", e))
            })?;
        let connector_type = match connector_type {
            0 => ConnectorType::Source,
            _ => ConnectorType::Sink,
        };

        let connectors: Vec<ConnectorDefinition> =
            ConnectorDefinition::get_platform_connectors(self.platform)
                .into_iter()
                .filter(|connector| connector.connector_type == connector_type)
                .collect();
        let names: Vec<String> = connectors
            .iter()
            .map(|c| match self.platform {
                Platform::Cloud => c.display_name.clone(),
                // Several self-managed classes can share a display name
                Platform::Oss => format!("{} ({})", c.display_name, c.connector_class),
            })
            .collect();
        let selection = FuzzySelect::with_theme(&ColorfulTheme::default())
            .with_prompt("Select connector (type to search)")
            .items(&names)
            .interact()
            .map_err(|e| ConnectUtilError::Config(format!("Failed to select connector: {}", e)))?;
        let connector = &connectors[selection];
        options.connector = Some(connector.connector_class.clone());

        if options.topics.is_empty() && self.takes_topics(connector) {
            options.topics = prompt_topics()?;
        }
        if self.platform == Platform::Cloud {
            if options.input_format.is_none() {
                options.input_format = prompt_format(connector, "input")?;
            }
            if options.output_format.is_none() {
                options.output_format = prompt_format(connector, "output")?;
            }
        }
        Ok(options)
    }

    /// Validates a connector configuration file: Terraform for Confluent Cloud, JSON for
    /// self-managed Kafka Connect
    ///
    /// Configuration errors are printed, and only returned as an error in strict mode.
    pub async fn validate_connector(&mut self, config_file: &str) -> Result<(), ConnectUtilError> {
        let config_path = Path::new(config_file);
        if !config_path.exists() {
            return Err(ConnectUtilError::Config(format!(
                "Configuration file not found: {}",
                config_file
            )));
        }

        let content = std::fs::read_to_string(config_path)?;
        let invalid = match self.platform {
            Platform::Cloud => self.validate_terraform(&content)?,
            Platform::Oss => self.validate_json(&content)?,
        };

        if self.strict && invalid > 0 {
            return Err(ConnectUtilError::Validation(format!(
                "{} connector configuration(s) are invalid",
                invalid
            )));
        }
        Ok(())
    }

    /// Validates self-managed connector JSON and returns the number of invalid connectors
    fn validate_json(&self, content: &str) -> Result<usize, ConnectUtilError> {
        let connectors: Vec<ParsedConnector> = kafka_connect::parse(content)?
            .into_iter()
            .map(|config| ParsedConnector {
                config,
                partial: false,
            })
            .collect();
        self.validate_all(&connectors)
    }

    /// Validates Terraform and returns the number of invalid connectors
    fn validate_terraform(&self, terraform_content: &str) -> Result<usize, ConnectUtilError> {
        // Check if the entire file is commented out
        let all_lines_commented = terraform_content
            .lines()
            .filter(|line| !line.trim().is_empty())
            .all(|line| line.trim().starts_with('#'));

        if all_lines_commented {
            println!("✅ File is commented out - no validation needed");
            println!("📋 Configuration Summary:");
            println!("  Status: Commented out");
            println!("  Note: This file contains no active connector configuration");
            return Ok(0);
        }

        // Parse the Terraform file to extract all connector configurations
        let parsed = self.parse_terraform(terraform_content)?;
        for (name, reason) in &parsed.skipped {
            println!("⚠️  Connector '{name}' was not checked: {reason}");
        }

        let invalid = self.validate_all(&parsed.connectors)?;

        // Validate environment-specific Terraform structure
        self.validate_terraform_structure(terraform_content)?;

        if self.strict && !parsed.skipped.is_empty() {
            return Err(ConnectUtilError::Validation(format!(
                "{} connector(s) could not be checked",
                parsed.skipped.len()
            )));
        }
        Ok(invalid)
    }

    /// Validates and reports on each connector, and returns how many are invalid
    fn validate_all(&self, connectors: &[ParsedConnector]) -> Result<usize, ConnectUtilError> {
        if connectors.is_empty() {
            return Err(ConnectUtilError::Config(
                "No connector configurations found in the file.".to_string(),
            ));
        }

        println!(
            "🔍 Found {} connector configuration(s) to validate",
            connectors.len()
        );

        let mut invalid = 0;
        for (index, ParsedConnector { config, partial }) in connectors.iter().enumerate() {
            println!(
                "\n--- Validating Connector {} of {} ---",
                index + 1,
                connectors.len()
            );

            let definition =
                ConnectorDefinition::get_platform_connector(self.platform, &config.connector_class);
            let report = self.check_config(config, definition.as_ref(), *partial);
            print_report(config, definition.as_ref(), &report);
            if !report.is_valid() {
                invalid += 1;
            }
        }
        Ok(invalid)
    }

    /// Runs every check on one connector configuration
    fn check_config(
        &self,
        config: &ConnectorConfig,
        definition: Option<&ConnectorDefinition>,
        partial: bool,
    ) -> Report {
        let mut report = Report::default();
        let mut all_config = config.config.clone();
        all_config.extend(config.sensitive_config.clone());

        match definition {
            Some(definition) => {
                if !partial {
                    report.errors.extend(definition.missing_errors(&all_config));
                }
                report.errors.extend(definition.value_errors(&all_config));
                report
                    .warnings
                    .extend(definition.unknown_option_warnings(&all_config));
            }
            None if self.platform == Platform::Cloud && is_custom(&config.config) => report.warning(
                "This is a custom connector, so its own options were not checked",
            ),
            None if self.platform == Platform::Cloud => {
                report.error(unknown_connector_message(&config.connector_class))
            }
            // Self-managed workers can run any plugin, so this is not an error by itself.
            None if ConnectorDefinition::get_connector_by_name(&config.connector_class)
                .is_some() =>
            {
                report.error(format!(
                    "'{}' is a Confluent Cloud connector; use --platform cloud, or its self-managed class",
                    config.connector_class
                ))
            }
            None => report.warning(format!(
                "'{}' is not in the catalog, so its own options were not checked",
                config.connector_class
            )),
        }

        report
            .warnings
            .extend(hardcoded_secret_warnings(config, definition));
        let connector_type = definition.map(|definition| &definition.connector_type);
        match self.platform {
            Platform::Cloud => {
                if let Some(definition) = definition {
                    report
                        .errors
                        .extend(definition.misplaced_sensitive_errors(&config.config));
                }
            }
            Platform::Oss => {
                let mut framework = Report::default();
                kafka_connect::validate_framework(&all_config, connector_type, &mut framework);
                // The catalog can require the same framework settings.
                framework
                    .errors
                    .retain(|error| !report.errors.contains(error));
                report.errors.extend(framework.errors);
            }
        }

        report
            .warnings
            .extend(self.hard_coded_secret_warnings(config, definition));

        if partial {
            report.warning(
                "Part of config_nonsensitive is only known to Terraform, so missing options and transforms were not checked",
            );
            return report;
        }

        smt::validate(
            &all_config,
            &SmtContext {
                platform: self.platform,
                connector_class: &config.connector_class,
                connector_type,
            },
            &mut report,
        );
        report
    }

    /// Secrets written into the file instead of being referenced. The value is never shown.
    fn hard_coded_secret_warnings(
        &self,
        config: &ConnectorConfig,
        definition: Option<&ConnectorDefinition>,
    ) -> Vec<String> {
        let is_literal = |value: &String| {
            !value.trim().is_empty()
                && !is_unresolved(value)
                && !crate::validation::is_placeholder(value)
        };
        // Terraform marks secrets by where they are; JSON has only the documented type to go by.
        // A secret in config_nonsensitive is already an error.
        let mut names: Vec<&str> = match self.platform {
            Platform::Cloud => config
                .sensitive_config
                .iter()
                .filter(|(_, value)| is_literal(value))
                .map(|(name, _)| name.as_str())
                .collect(),
            Platform::Oss => definition
                .into_iter()
                .flat_map(|definition| &definition.sensitive_configs)
                .filter(|name| config.config.get(*name).is_some_and(is_literal))
                .map(String::as_str)
                .collect(),
        };
        names.sort_unstable();
        let suggestion = match self.platform {
            Platform::Cloud => "a sensitive variable, such as var.secret",
            Platform::Oss => "a config provider, such as ${file:/path/to/secrets.properties:key}",
        };
        names
            .into_iter()
            .map(|name| format!("'{name}' is hard-coded in this file; use {suggestion}"))
            .collect()
    }

    /// Parses Terraform content and extracts all connector configurations
    /// Uses hcl-rs to properly parse HCL structure
    fn parse_terraform(
        &self,
        terraform_content: &str,
    ) -> Result<ParsedTerraform, ConnectUtilError> {
        // Parse the HCL content
        let body: Body = parse_hcl(terraform_content)?;

        let locals = locals(&body);
        let mut parsed = ParsedTerraform::default();
        for block in body.blocks() {
            let labels = block.labels();
            let is_module = block.identifier() == "module";
            let name = match (block.identifier(), labels) {
                ("resource", [kind, name, ..]) if kind.as_str() == "confluent_connector" => name,
                // Legacy module blocks take the same two maps
                ("module", [name, ..]) => name,
                _ => continue,
            };
            let name = name.as_str().to_string();
            let attribute = |key: &str| block.body().attributes().find(|attr| attr.key() == key);
            let Some(nonsensitive) = attribute("config_nonsensitive") else {
                // Other modules have nothing to do with connectors. A connector resource without
                // the attribute is reported by the structure check.
                if !is_module {
                    parsed.skip(name, "it has no config_nonsensitive");
                }
                continue;
            };

            let config = self.extract_map(nonsensitive.expr(), &locals, 0);
            let sensitive_config = attribute("config_sensitive")
                .map(|attr| self.extract_map(attr.expr(), &locals, 0).values)
                .unwrap_or_default();
            match config.values.get("connector.class") {
                // Custom connectors often take the class from their plugin, or leave it out.
                class if is_custom(&config.values) => parsed.connectors.push(ParsedConnector {
                    config: ConnectorConfig {
                        name,
                        connector_class: class.cloned().unwrap_or_else(|| "CUSTOM".to_string()),
                        config: config.values,
                        sensitive_config,
                    },
                    partial: config.partial,
                }),
                Some(class) if !is_unresolved(class) => parsed.connectors.push(ParsedConnector {
                    config: ConnectorConfig {
                        name,
                        connector_class: class.clone(),
                        config: config.values,
                        sensitive_config,
                    },
                    partial: config.partial,
                }),
                Some(_) => parsed.skip(name, "connector.class is not a literal value"),
                None if config.partial => parsed.skip(
                    name,
                    "config_nonsensitive is not a literal map, so connector.class is unknown",
                ),
                None => parsed.skip(name, "connector.class is missing"),
            }
        }

        Ok(parsed)
    }

    /// Reads the settings of a map expression. Follows `merge(...)` and references to `locals` in
    /// the same file; anything else is only known to Terraform and makes the result partial.
    fn extract_map(
        &self,
        expr: &Expression,
        locals: &HashMap<String, &Expression>,
        depth: usize,
    ) -> ConfigMap {
        let unknown = ConfigMap {
            partial: true,
            ..ConfigMap::default()
        };
        // Locals can refer to each other in a circle.
        if depth > MAX_EXPRESSION_DEPTH {
            return unknown;
        }
        match expr {
            Expression::Object(_) => ConfigMap {
                values: self.extract_map_from_expression(expr).unwrap_or_default(),
                partial: false,
            },
            Expression::Parenthesis(inner) => self.extract_map(inner, locals, depth + 1),
            Expression::FuncCall(call)
                if call.name.to_string() == "merge" && !call.expand_final =>
            {
                let mut merged = ConfigMap::default();
                for arg in &call.args {
                    let map = self.extract_map(arg, locals, depth + 1);
                    merged.values.extend(map.values);
                    merged.partial |= map.partial;
                }
                merged
            }
            Expression::Traversal(traversal) => {
                let local = match (&traversal.expr, traversal.operators.as_slice()) {
                    (Expression::Variable(root), [TraversalOperator::GetAttr(name)])
                        if root.as_str() == "local" =>
                    {
                        locals.get(name.as_str())
                    }
                    _ => None,
                };
                local.map_or(unknown, |expr| self.extract_map(expr, locals, depth + 1))
            }
            _ => unknown,
        }
    }

    fn extract_map_from_expression(&self, expr: &Expression) -> Option<HashMap<String, String>> {
        match expr {
            Expression::Object(map) => {
                let mut result = HashMap::new();
                for (key, value) in map.iter() {
                    if let Some(str_value) = self.extract_string_from_expression(value) {
                        result.insert(key.to_string(), str_value);
                    }
                }
                Some(result)
            }
            _ => None,
        }
    }

    #[allow(clippy::only_used_in_recursion)] // This is a recursive function
    fn extract_string_from_expression(&self, expr: &Expression) -> Option<String> {
        match expr {
            Expression::String(s) => Some(s.to_string()),
            Expression::Variable(var) => Some(format!("var.{}", var.as_str())),
            Expression::FuncCall(func) => {
                // Handle function calls like join(",", [...])
                // FuncCall is a Box, so we need to dereference it
                // The full name, so that `provider::x::join` is not taken for the built-in `join`
                let func_name = func.name.to_string();
                if func_name == "join" {
                    if let [Expression::String(separator), Expression::Array(arr)] =
                        func.args.as_slice()
                    {
                        let values: Vec<String> = arr
                            .iter()
                            .filter_map(|e| self.extract_string_from_expression(e))
                            .collect();
                        return Some(values.join(separator));
                    }
                }
                Some(format!("${{{}(...)}}", func_name))
            }
            Expression::Array(arr) => {
                let values: Vec<String> = arr
                    .iter()
                    .filter_map(|e| self.extract_string_from_expression(e))
                    .collect();
                Some(format!("[{}]", values.join(", ")))
            }
            Expression::Number(n) => Some(n.to_string()),
            Expression::Bool(b) => Some(b.to_string()),
            Expression::Null => None,
            // References, templates and conditionals are only known when Terraform runs. Keep
            // them as `${...}`, so that the option counts as set but its value is not checked.
            _ => {
                let source = hcl::format::to_string(expr).unwrap_or_default();
                Some(if is_unresolved(&source) {
                    source
                } else {
                    format!("${{{}}}", source)
                })
            }
        }
    }

    fn validate_terraform_structure(
        &self,
        terraform_content: &str,
    ) -> Result<(), ConnectUtilError> {
        println!("🔍 Validating Terraform structure...");

        // Parse the HCL content to validate structure properly
        let body: Body = parse_hcl(terraform_content)?;

        // Validate each confluent_connector resource block and module block individually
        let mut connector_count = 0;
        let mut module_count = 0;
        for block in body.blocks() {
            if block.identifier() == "resource" {
                let labels = block.labels();
                if labels.len() >= 2 && labels[0].as_str() == "confluent_connector" {
                    connector_count += 1;
                    let resource_name = labels[1].as_str();
                    self.validate_resource_block(block.body(), resource_name)?;
                }
            } else if block.identifier() == "module" {
                // Check if this module has connector configuration by looking for config_nonsensitive
                let has_connector_config = block.body().attributes().any(|attr| {
                    attr.key() == "config_nonsensitive" || attr.key() == "config_sensitive"
                });
                if has_connector_config {
                    module_count += 1;
                    let labels = block.labels();
                    let module_name = if !labels.is_empty() {
                        labels[0].as_str()
                    } else {
                        "unknown"
                    };
                    self.validate_module_block(block.body(), module_name)?;
                }
            }
        }

        let total_count = connector_count + module_count;
        if total_count == 0 {
            return Err(ConnectUtilError::Config(
                "❌ No connector configurations found in file (no 'confluent_connector' resources or connector modules)".to_string(),
            ));
        }

        if connector_count > 0 && module_count > 0 {
            println!(
                "  ✅ Validated {} connector resource(s) and {} module(s)",
                connector_count, module_count
            );
        } else if connector_count > 0 {
            println!("  ✅ Validated {} connector resource(s)", connector_count);
        } else {
            println!("  ✅ Validated {} connector module(s)", module_count);
        }
        println!("✅ Terraform structure validation passed!");
        Ok(())
    }

    /// Validates a single resource block structure
    /// Ensures all required fields and nested blocks are present and correctly formatted
    fn validate_resource_block(
        &self,
        body: &Body,
        resource_name: &str,
    ) -> Result<(), ConnectUtilError> {
        // Check for environment block with correct structure
        let mut has_environment = false;
        let mut environment_has_id = false;
        let mut environment_attrs = Vec::new();
        for block in body.blocks() {
            if block.identifier() == "environment" {
                has_environment = true;
                // Check if environment block has 'id' attribute
                for attr in block.body().attributes() {
                    environment_attrs.push(attr.key().to_string());
                    if attr.key() == "id" {
                        environment_has_id = true;
                    }
                }
                break;
            }
        }

        if !has_environment {
            return Err(ConnectUtilError::Config(format!(
                "❌ Resource '{}' missing 'environment {{ id = ... }}' block",
                resource_name
            )));
        }
        if !environment_has_id {
            return Err(ConnectUtilError::Config(format!(
                "❌ Resource '{}' environment block must have 'id' attribute (found: {})",
                resource_name,
                if environment_attrs.is_empty() {
                    "none".to_string()
                } else {
                    environment_attrs.join(", ")
                }
            )));
        }

        // The provider does not require kafka_cluster or status
        let mut has_kafka_cluster = false;
        let mut kafka_cluster_has_id = false;
        for block in body.blocks() {
            if block.identifier() == "kafka_cluster" {
                has_kafka_cluster = true;
                // Check if kafka_cluster block has 'id' attribute
                for attr in block.body().attributes() {
                    if attr.key() == "id" {
                        kafka_cluster_has_id = true;
                        break;
                    }
                }
                break;
            }
        }

        if has_kafka_cluster && !kafka_cluster_has_id {
            return Err(ConnectUtilError::Config(format!(
                "❌ Resource '{}' kafka_cluster block must have 'id' attribute",
                resource_name
            )));
        }

        // Check for config_sensitive attribute
        let mut has_config_sensitive = false;
        for attr in body.attributes() {
            if attr.key() == "config_sensitive" {
                has_config_sensitive = true;
                break;
            }
        }
        if !has_config_sensitive {
            return Err(ConnectUtilError::Config(format!(
                "❌ Resource '{}' missing 'config_sensitive' attribute",
                resource_name
            )));
        }

        // Check for config_nonsensitive attribute
        let mut has_config_nonsensitive = false;
        for attr in body.attributes() {
            if attr.key() == "config_nonsensitive" {
                has_config_nonsensitive = true;
                break;
            }
        }
        if !has_config_nonsensitive {
            return Err(ConnectUtilError::Config(format!(
                "❌ Resource '{}' missing 'config_nonsensitive' attribute",
                resource_name
            )));
        }

        Ok(())
    }

    /// Validates a single module block structure
    /// Modules use attributes instead of blocks for environment and kafka_cluster
    fn validate_module_block(
        &self,
        body: &Body,
        module_name: &str,
    ) -> Result<(), ConnectUtilError> {
        // Check for status field
        let mut has_status = false;
        for attr in body.attributes() {
            if attr.key() == "status" {
                has_status = true;
                break;
            }
        }
        if !has_status {
            return Err(ConnectUtilError::Config(format!(
                "❌ Module '{}' missing 'status' field",
                module_name
            )));
        }

        // Check for environment or environment_id attribute (modules use attributes, not blocks)
        let mut has_environment = false;
        for attr in body.attributes() {
            if attr.key() == "environment" || attr.key() == "environment_id" {
                has_environment = true;
                break;
            }
        }
        if !has_environment {
            return Err(ConnectUtilError::Config(format!(
                "❌ Module '{}' missing 'environment' or 'environment_id' attribute",
                module_name
            )));
        }

        // Check for kafka_cluster attribute (modules use attributes, not blocks)
        let mut has_kafka_cluster = false;
        for attr in body.attributes() {
            if attr.key() == "kafka_cluster" {
                has_kafka_cluster = true;
                break;
            }
        }
        if !has_kafka_cluster {
            return Err(ConnectUtilError::Config(format!(
                "❌ Module '{}' missing 'kafka_cluster' attribute",
                module_name
            )));
        }

        // Check for config_sensitive attribute
        let mut has_config_sensitive = false;
        for attr in body.attributes() {
            if attr.key() == "config_sensitive" {
                has_config_sensitive = true;
                break;
            }
        }
        if !has_config_sensitive {
            return Err(ConnectUtilError::Config(format!(
                "❌ Module '{}' missing 'config_sensitive' attribute",
                module_name
            )));
        }

        // Check for config_nonsensitive attribute
        let mut has_config_nonsensitive = false;
        for attr in body.attributes() {
            if attr.key() == "config_nonsensitive" {
                has_config_nonsensitive = true;
                break;
            }
        }
        if !has_config_nonsensitive {
            return Err(ConnectUtilError::Config(format!(
                "❌ Module '{}' missing 'config_nonsensitive' attribute",
                module_name
            )));
        }

        Ok(())
    }

    pub async fn list_plugins(
        &mut self,
        filter_type: Option<String>,
    ) -> Result<(), ConnectUtilError> {
        let all_connectors = ConnectorDefinition::get_platform_connectors(self.platform);

        let filtered_connectors = if let Some(filter) = filter_type {
            let connector_type = match filter.to_lowercase().as_str() {
                "source" => ConnectorType::Source,
                "sink" => ConnectorType::Sink,
                _ => {
                    return Err(ConnectUtilError::Config(
                        "Invalid filter type. Use 'source' or 'sink'".to_string(),
                    ));
                }
            };
            all_connectors
                .into_iter()
                .filter(|c| c.connector_type == connector_type)
                .collect()
        } else {
            all_connectors
        };

        println!("Available connector plugins:");
        for connector in filtered_connectors {
            let connector_type_str = match connector.connector_type {
                ConnectorType::Source => "source",
                ConnectorType::Sink => "sink",
            };
            println!("  - {} ({})", connector.display_name, connector_type_str);
            println!("    Class: {}", connector.connector_class);
            println!("    Description: {}", connector.description);
        }

        Ok(())
    }
}

/// Whether this is a custom connector that the user uploaded to Confluent Cloud.
fn is_custom(config: &HashMap<String, String>) -> bool {
    config
        .get("confluent.connector.type")
        .is_some_and(|kind| kind.eq_ignore_ascii_case("CUSTOM"))
        || config.contains_key("confluent.custom.plugin.id")
}

fn file_exists(path: &str) -> ConnectUtilError {
    ConnectUtilError::Config(format!("{path} already exists. Use --force to replace it"))
}

/// Writes a file, without replacing an existing one unless `force` is set
fn write_file(path: &str, content: &str, force: bool) -> Result<(), ConnectUtilError> {
    if force {
        std::fs::write(path, content)?;
        return Ok(());
    }
    match std::fs::File::create_new(path) {
        Ok(mut file) => Ok(file.write_all(content.as_bytes())?),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Err(file_exists(path)),
        Err(error) => Err(error.into()),
    }
}

/// Rejects settings that the connector does not have or does not accept
fn check_settings(
    connector: &ConnectorDefinition,
    settings: &[(String, String)],
) -> Result<(), ConnectUtilError> {
    let config: HashMap<String, String> = settings
        .iter()
        // Terraform references are not known yet
        .filter(|(_, value)| !value.starts_with("var.") && !value.starts_with("local."))
        .cloned()
        .collect();
    let names: HashMap<String, String> = settings.iter().cloned().collect();
    let mut problems = connector.unknown_option_warnings(&names);
    problems.extend(connector.value_errors(&config));
    if problems.is_empty() {
        Ok(())
    } else {
        Err(ConnectUtilError::Config(problems.join("\n")))
    }
}

/// Asks for topics. An empty answer leaves a placeholder.
#[cfg(not(tarpaulin_include))]
fn prompt_topics() -> Result<Vec<String>, ConnectUtilError> {
    let answer: String = Input::with_theme(&ColorfulTheme::default())
        .with_prompt("Topics, separated by commas (leave empty to fill in later)")
        .allow_empty(true)
        .validate_with(|answer: &String| parse_topics(answer).map(|_| ()))
        .interact_text()
        .map_err(|e| ConnectUtilError::Config(format!("Failed to get topics: {e}")))?;
    parse_topics(&answer).map_err(ConnectUtilError::UserInput)
}

/// Asks for the input or output data format, if the connector has that option.
#[cfg(not(tarpaulin_include))]
fn prompt_format(
    connector: &ConnectorDefinition,
    direction: &str,
) -> Result<Option<DataFormat>, ConnectUtilError> {
    let Some(field) = connector.option(&format!("{direction}.data.format")) else {
        return Ok(None);
    };
    let mut formats = DataFormat::choices(field);
    let skip = match &field.default_value {
        Some(default) => format!("Skip (use the default, {default})"),
        None => "Skip (fill in later)".to_string(),
    };
    let items = std::iter::once(skip).chain(
        formats
            .iter()
            .map(|format| format.to_terraform_value().to_string()),
    );
    let selection = Select::with_theme(&ColorfulTheme::default())
        .with_prompt(format!("Select {direction} data format"))
        .items(items)
        .default(0)
        .interact()
        .map_err(|e| ConnectUtilError::Config(format!("Failed to select data format: {e}")))?;
    Ok((selection > 0).then(|| formats.remove(selection - 1)))
}

/// Splits a comma-separated list of topics and checks the names against Kafka's rules.
fn parse_topics(answer: &str) -> Result<Vec<String>, String> {
    let mut topics: Vec<String> = Vec::new();
    for topic in answer.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        let allowed = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
        if topic.len() > 249 || topic == "." || topic == ".." || !topic.chars().all(allowed) {
            return Err(format!(
                "'{topic}' is not a valid topic name. Use up to 249 letters, digits, '.', '_' and '-'"
            ));
        }
        if !topics.iter().any(|seen| seen == topic) {
            topics.push(topic.to_string());
        }
    }
    Ok(topics)
}

fn print_report(
    config: &ConnectorConfig,
    definition: Option<&ConnectorDefinition>,
    report: &Report,
) {
    if report.is_valid() {
        println!("✅ Configuration is valid!");
        println!("📋 Configuration Summary:");
        println!(
            "  Connector: {}",
            definition.map_or(&config.connector_class, |d| &d.display_name)
        );
        println!("  Non-sensitive configs: {} fields", config.config.len());
        println!(
            "  Sensitive configs: {} fields",
            config.sensitive_config.len()
        );
    } else {
        println!("❌ Configuration validation failed:");
        for error in &report.errors {
            println!("  {}", error);
        }
    }
    for warning in &report.warnings {
        println!("  ⚠️  {}", warning);
    }
}

/// Explains an unknown class, pointing at the likely intended one
fn unknown_connector_message(class: &str) -> String {
    let normalize = |name: &str| -> String {
        name.chars()
            .filter(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .collect()
    };
    let wanted = normalize(class);
    if ConnectorDefinition::get_platform_connector(Platform::Oss, class).is_some() {
        return format!(
            "Unknown connector: {}. It is a self-managed connector; use --platform oss",
            class
        );
    }
    match ConnectorDefinition::get_all_connectors()
        .into_iter()
        .find(|connector| normalize(&connector.name) == wanted)
    {
        Some(connector) => format!(
            "Unknown connector: {}. Did you mean '{}'?",
            class, connector.name
        ),
        None => format!("Unknown connector: {}", class),
    }
}

/// Warn about literal secrets without ever including the value in the message.
fn hardcoded_secret_warnings(
    config: &ConnectorConfig,
    definition: Option<&ConnectorDefinition>,
) -> Vec<String> {
    let is_literal = |value: &str| {
        let trimmed = value.trim();
        !trimmed.is_empty() && !trimmed.contains("<REPLACE_WITH_") && !is_unresolved(trimmed)
    };
    let advice = "Use a Terraform variable (var.*) or a config provider such as ${file:...}";
    let mut warnings = Vec::new();
    for (name, value) in &config.sensitive_config {
        if is_literal(value) {
            warnings.push(format!(
                "Sensitive configuration '{name}' has a hard-coded value. {advice}"
            ));
        }
    }
    for (name, value) in &config.config {
        let looks_secret = match definition {
            Some(definition) => definition
                .sensitive_configs
                .iter()
                .any(|secret| secret == name),
            None => {
                let lower = name.to_ascii_lowercase();
                lower.contains("password") || lower.contains("secret")
            }
        };
        if looks_secret && is_literal(value) {
            warnings.push(format!(
                "Option '{name}' looks like a hard-coded secret. {advice}"
            ));
        }
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;

    impl ConnectUtilApp {
        fn parse_terraform_configs(
            &self,
            content: &str,
        ) -> Result<Vec<ConnectorConfig>, ConnectUtilError> {
            let parsed = self.parse_terraform(content)?;
            Ok(parsed.connectors.into_iter().map(|c| c.config).collect())
        }
    }

    use hcl::Object;

    #[tokio::test]
    async fn test_parse_terraform_config_success() {
        let app = ConnectUtilApp::new().await.unwrap();
        let terraform_content = r#"
        module "test_connector" {
          config_sensitive = {
            "connection.password" = "secret_password"
          }
          config_nonsensitive = {
            "connector.class" = "PostgresSink"
            "connection.host" = "localhost"
            "connection.port" = "5432"
            "connection.user" = "test_user"
            "db.name" = "test_db"
          }
        }
        "#;

        let result = app.parse_terraform_configs(terraform_content);
        assert!(result.is_ok(), "Should parse valid Terraform config");

        let configs = result.unwrap();
        assert!(!configs.is_empty(), "Should have at least one config");
        let config = &configs[0];
        assert_eq!(config.connector_class, "PostgresSink");
        assert_eq!(
            config.config.get("connection.host"),
            Some(&"localhost".to_string())
        );
        assert_eq!(
            config.config.get("connection.port"),
            Some(&"5432".to_string())
        );
        assert_eq!(
            config.sensitive_config.get("connection.password"),
            Some(&"secret_password".to_string())
        );
    }

    #[tokio::test]
    async fn test_only_the_built_in_join_is_evaluated() {
        let app = ConnectUtilApp::new().await.unwrap();
        let terraform_content = r#"
        resource "confluent_connector" "test" {
          config_nonsensitive = {
            "connector.class" = "PostgresSink"
            "topics"          = join(",", ["a", "b"])
            "db.name"         = provider::custom::join(",", ["a", "b"])
          }
        }
        "#;

        let configs = app.parse_terraform_configs(terraform_content).unwrap();
        let get = |key: &str| configs[0].config.get(key).map(String::as_str);
        assert_eq!(get("topics"), Some("a,b"));
        assert_eq!(get("db.name"), Some("${provider::custom::join(...)}"));
    }

    #[tokio::test]
    async fn test_parse_terraform_config_with_comments() {
        let app = ConnectUtilApp::new().await.unwrap();
        let terraform_content = r#"
        module "test_connector" {
          config_sensitive = {
            "connection.password" = "secret_password"
          }
          config_nonsensitive = {
            "connector.class" = "PostgresSink"
            # This is a comment
            "connection.host" = "localhost"
            "connection.port" = "5432"
            # Another comment
            "connection.user" = "test_user"
            "db.name" = "test_db"
          }
        }
        "#;

        let result = app.parse_terraform_configs(terraform_content);
        assert!(
            result.is_ok(),
            "Should parse Terraform config with comments"
        );

        let configs = result.unwrap();
        assert!(!configs.is_empty(), "Should have at least one config");
        let config = &configs[0];
        assert_eq!(config.connector_class, "PostgresSink");
        assert_eq!(
            config.config.get("connection.host"),
            Some(&"localhost".to_string())
        );
        assert_eq!(
            config.config.get("connection.port"),
            Some(&"5432".to_string())
        );
        assert_eq!(
            config.sensitive_config.get("connection.password"),
            Some(&"secret_password".to_string())
        );
    }

    #[tokio::test]
    async fn test_parse_terraform_config_missing_connector_class() {
        let app = ConnectUtilApp::new().await.unwrap();
        let terraform_content = r#"
        module "test_connector" {
          config_sensitive = {
            "connection.password" = "secret_password"
          }
          config_nonsensitive = {
            "connection.host" = "localhost"
            "connection.port" = "5432"
            "connection.user" = "test_user"
            "db.name" = "test_db"
          }
        }
        "#;

        let result = app.parse_terraform_configs(terraform_content);
        assert!(
            result.is_ok(),
            "Should parse even without connector.class (returns empty list)"
        );
        let configs = result.unwrap();
        assert!(
            configs.is_empty(),
            "Should return empty list when connector.class is missing"
        );
    }

    #[tokio::test]
    async fn test_parse_terraform_config_entirely_commented() {
        let app = ConnectUtilApp::new().await.unwrap();
        let terraform_content = r#"
        # module "test_connector" {
        #   config_sensitive = {
        #     "connection.password" = "secret_password"
        #   }
        #   config_nonsensitive = {
        #     "connector.class" = "PostgresSink"
        #     "connection.host" = "localhost"
        #     "connection.port" = "5432"
        #     "connection.user" = "test_user"
        #     "db.name" = "test_db"
        #   }
        # }
        "#;

        let result = app.parse_terraform_configs(terraform_content);
        assert!(
            result.is_ok(),
            "Should parse even when entire file is commented (returns empty list)"
        );
        let configs = result.unwrap();
        assert!(
            configs.is_empty(),
            "Should return empty list when entire file is commented"
        );
    }

    #[tokio::test]
    async fn test_add_connector_specific_config_postgres_cdc() {
        let _app = ConnectUtilApp::new().await.unwrap();
        let mut config_obj = Object::new();
        let connector_def =
            ConnectorDefinition::get_connector_by_name("PostgresCdcSourceV2").unwrap();

        let options = TerraformConfigOptions {
            connector_name: "test".to_string(),
            connector: connector_def.clone(),
            topics: vec![],
            input_data_format: None,
            output_data_format: None,
        };
        let result = TerraformGenerator::add_connector_specific_config_to_object(
            &mut config_obj,
            &connector_def,
            &options,
        );
        assert!(result.is_ok(), "Should successfully add connector config");

        // Check that configuration was added to config object
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("database.sslmode")));
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("publication.name")));
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("snapshot.mode")));
    }

    #[tokio::test]
    async fn test_add_connector_specific_config_s3_sink() {
        let _app = ConnectUtilApp::new().await.unwrap();
        let mut config_obj = Object::new();
        let connector_def = ConnectorDefinition::get_connector_by_name("S3_SINK").unwrap();

        let options = TerraformConfigOptions {
            connector_name: "test".to_string(),
            connector: connector_def.clone(),
            topics: vec![],
            input_data_format: None,
            output_data_format: None,
        };
        let result = TerraformGenerator::add_connector_specific_config_to_object(
            &mut config_obj,
            &connector_def,
            &options,
        );
        assert!(result.is_ok(), "Should successfully add connector config");

        // Check that configuration was added to config object
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("s3.bucket.name")));
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("topics.dir")));
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("input.data.format")));
    }

    #[tokio::test]
    async fn test_add_connector_specific_config_unknown_connector() {
        let _app = ConnectUtilApp::new().await.unwrap();
        let mut config_obj = Object::new();
        let connector_def = ConnectorDefinition {
            name: "UnknownConnector".to_string(),
            display_name: "Unknown Connector".to_string(),
            connector_class: "UnknownConnector".to_string(),
            connector_type: ConnectorType::Source,
            description: "Unknown connector".to_string(),
            required_configs: vec![],
            optional_configs: vec![],
            sensitive_configs: vec![],
        };

        let options = TerraformConfigOptions {
            connector_name: "test".to_string(),
            connector: connector_def.clone(),
            topics: vec![],
            input_data_format: None,
            output_data_format: None,
        };
        let result = TerraformGenerator::add_connector_specific_config_to_object(
            &mut config_obj,
            &connector_def,
            &options,
        );
        assert!(result.is_ok(), "Should not panic for unknown connector");
        // Unknown connectors should not add any config
        assert!(
            config_obj.is_empty(),
            "Unknown connector should not add any config"
        );
    }

    #[tokio::test]
    async fn test_environment_specific_terraform_generation() {
        let _app = ConnectUtilApp::new().await.unwrap();
        let connector = ConnectorDefinition::get_connector_by_name("PostgresSink").unwrap();

        // Test production environment
        let prod_options = TerraformConfigOptions {
            connector_name: "test-connector".to_string(),
            connector: connector.clone(),
            topics: vec!["test-topic".to_string()],
            input_data_format: None,
            output_data_format: None,
        };

        let generator = TerraformGenerator;
        let prod_result = generator.generate_connector_config(prod_options);
        assert!(prod_result.is_ok());
        let prod_terraform = prod_result.unwrap();

        // Check that terraform is generated with resource format
        assert!(prod_terraform.contains("resource \"confluent_connector\""));
        assert!(prod_terraform.contains("status = var.status"));
        assert!(prod_terraform.contains("environment {"));
        assert!(prod_terraform.contains("kafka_cluster {"));

        // Test dev environment
        let dev_options = TerraformConfigOptions {
            connector_name: "test-connector".to_string(),
            connector: connector.clone(),
            topics: vec!["test-topic".to_string()],
            input_data_format: None,
            output_data_format: None,
        };

        let dev_result = generator.generate_connector_config(dev_options);
        assert!(dev_result.is_ok());
        let dev_terraform = dev_result.unwrap();

        // Check dev-specific values
        assert!(dev_terraform.contains("resource \"confluent_connector\""));
        assert!(dev_terraform.contains("status = var.status"));
        assert!(dev_terraform.contains("environment {"));
        assert!(dev_terraform.contains("kafka_cluster {"));
    }

    #[tokio::test]
    async fn test_terraform_structure_validation() {
        let app = ConnectUtilApp::new().await.unwrap();

        // Test resource-based Terraform validation
        let terraform = r#"
resource "confluent_connector" "test_connector" {
  status = "RUNNING"

  environment {
    id = var.environment_id
  }

  kafka_cluster {
    id = var.kafka_cluster.id
  }

  config_sensitive = {
    "connection.password" = "secret"
  }

  config_nonsensitive = {
    "connector.class" = "PostgresSink"
    "name" = "test-connector"
  }

  lifecycle {
    ignore_changes = [
      config_nonsensitive["kafka.deployment.type"],
    ]
  }
}
"#;

        let result = app.validate_terraform_structure(terraform);
        assert!(
            result.is_ok(),
            "Resource-based Terraform structure should be valid"
        );

        // Test invalid Terraform (missing required blocks)
        let invalid_terraform = r#"
resource "confluent_connector" "test_connector" {
  status = "RUNNING"
  # Missing environment and kafka_cluster blocks
  config_sensitive = {
    "connection.password" = "secret"
  }
  config_nonsensitive = {
    "connector.class" = "PostgresSink"
    "name" = "test-connector"
  }
}
"#;

        let result = app.validate_terraform_structure(invalid_terraform);
        assert!(
            result.is_err(),
            "Invalid Terraform structure should fail validation"
        );
    }

    #[tokio::test]
    async fn test_validate_terraform_structure_with_modules() {
        let app = ConnectUtilApp::new().await.unwrap();

        // Test module-based Terraform validation
        let terraform = r#"
module "test-connector" {
  source = "../../modules/connector"

  status = "RUNNING"
  environment = var.environment
  environment_id = var.environment_id
  kafka_cluster = local.cluster

  config_sensitive = {
    "database.password" = "secret"
  }

  config_nonsensitive = {
    "connector.class" = "MySqlCdcSourceV2"
    "name" = "test-connector"
  }
}
"#;

        let result = app.validate_terraform_structure(terraform);
        assert!(
            result.is_ok(),
            "Module-based Terraform structure should be valid"
        );
    }

    #[tokio::test]
    async fn test_validate_terraform_structure_mixed_resources_and_modules() {
        let app = ConnectUtilApp::new().await.unwrap();

        // Test mixed resource and module blocks
        let terraform = r#"
resource "confluent_connector" "test_resource" {
  status = "RUNNING"
  environment {
    id = var.environment_id
  }
  kafka_cluster {
    id = var.kafka_cluster.id
  }
  config_sensitive = {}
  config_nonsensitive = {
    "connector.class" = "PostgresSink"
  }
}

module "test_module" {
  source = "../../modules/connector"
  status = "RUNNING"
  environment = var.environment
  kafka_cluster = local.cluster
  config_sensitive = {}
  config_nonsensitive = {
    "connector.class" = "MySqlCdcSourceV2"
  }
}
"#;

        let result = app.validate_terraform_structure(terraform);
        assert!(
            result.is_ok(),
            "Mixed resource and module blocks should be valid"
        );
    }

    #[tokio::test]
    async fn test_validate_resource_block_without_status() {
        let app = ConnectUtilApp::new().await.unwrap();
        let terraform = r#"
resource "confluent_connector" "test" {
  environment {
    id = var.environment_id
  }
  kafka_cluster {
    id = var.kafka_cluster.id
  }
  config_sensitive = {}
  config_nonsensitive = {
    "connector.class" = "PostgresSink"
  }
}
"#;
        let body: Body = hcl::from_str(terraform).unwrap();
        let resource_block = body
            .blocks()
            .find(|b| {
                b.identifier() == "resource"
                    && b.labels().len() >= 2
                    && b.labels()[0].as_str() == "confluent_connector"
            })
            .unwrap();

        let result = app.validate_resource_block(resource_block.body(), "test");
        assert!(result.is_ok(), "{result:?}");
    }

    #[tokio::test]
    async fn test_validate_resource_block_missing_environment() {
        let app = ConnectUtilApp::new().await.unwrap();
        let terraform = r#"
resource "confluent_connector" "test" {
  status = "RUNNING"
  kafka_cluster {
    id = var.kafka_cluster.id
  }
  config_sensitive = {}
  config_nonsensitive = {
    "connector.class" = "PostgresSink"
  }
}
"#;
        let body: Body = hcl::from_str(terraform).unwrap();
        let resource_block = body
            .blocks()
            .find(|b| {
                b.identifier() == "resource"
                    && b.labels().len() >= 2
                    && b.labels()[0].as_str() == "confluent_connector"
            })
            .unwrap();

        let result = app.validate_resource_block(resource_block.body(), "test");
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("missing 'environment"));
    }

    #[tokio::test]
    async fn test_validate_resource_block_environment_wrong_attribute() {
        let app = ConnectUtilApp::new().await.unwrap();
        let terraform = r#"
resource "confluent_connector" "test" {
  status = "RUNNING"
  environment {
    exo = var.environment_id
  }
  kafka_cluster {
    id = var.kafka_cluster.id
  }
  config_sensitive = {}
  config_nonsensitive = {
    "connector.class" = "PostgresSink"
  }
}
"#;
        let body: Body = hcl::from_str(terraform).unwrap();
        let resource_block = body
            .blocks()
            .find(|b| {
                b.identifier() == "resource"
                    && b.labels().len() >= 2
                    && b.labels()[0].as_str() == "confluent_connector"
            })
            .unwrap();

        let result = app.validate_resource_block(resource_block.body(), "test");
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("environment block must have 'id' attribute"));
    }

    #[tokio::test]
    async fn test_validate_resource_block_without_kafka_cluster() {
        let app = ConnectUtilApp::new().await.unwrap();
        let terraform = r#"
resource "confluent_connector" "test" {
  status = "RUNNING"
  environment {
    id = var.environment_id
  }
  config_sensitive = {}
  config_nonsensitive = {
    "connector.class" = "PostgresSink"
  }
}
"#;
        let body: Body = hcl::from_str(terraform).unwrap();
        let resource_block = body
            .blocks()
            .find(|b| {
                b.identifier() == "resource"
                    && b.labels().len() >= 2
                    && b.labels()[0].as_str() == "confluent_connector"
            })
            .unwrap();

        let result = app.validate_resource_block(resource_block.body(), "test");
        assert!(result.is_ok(), "{result:?}");
    }

    #[tokio::test]
    async fn test_validate_resource_block_kafka_cluster_wrong_attribute() {
        let app = ConnectUtilApp::new().await.unwrap();
        let terraform = r#"
resource "confluent_connector" "test" {
  status = "RUNNING"
  environment {
    id = var.environment_id
  }
  kafka_cluster {
    name = var.kafka_cluster.name
  }
  config_sensitive = {}
  config_nonsensitive = {
    "connector.class" = "PostgresSink"
  }
}
"#;
        let body: Body = hcl::from_str(terraform).unwrap();
        let resource_block = body
            .blocks()
            .find(|b| {
                b.identifier() == "resource"
                    && b.labels().len() >= 2
                    && b.labels()[0].as_str() == "confluent_connector"
            })
            .unwrap();

        let result = app.validate_resource_block(resource_block.body(), "test");
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("kafka_cluster block must have 'id' attribute"));
    }

    #[tokio::test]
    async fn test_validate_resource_block_missing_config_sensitive() {
        let app = ConnectUtilApp::new().await.unwrap();
        let terraform = r#"
resource "confluent_connector" "test" {
  status = "RUNNING"
  environment {
    id = var.environment_id
  }
  kafka_cluster {
    id = var.kafka_cluster.id
  }
  config_nonsensitive = {
    "connector.class" = "PostgresSink"
  }
}
"#;
        let body: Body = hcl::from_str(terraform).unwrap();
        let resource_block = body
            .blocks()
            .find(|b| {
                b.identifier() == "resource"
                    && b.labels().len() >= 2
                    && b.labels()[0].as_str() == "confluent_connector"
            })
            .unwrap();

        let result = app.validate_resource_block(resource_block.body(), "test");
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("missing 'config_sensitive'"));
    }

    #[tokio::test]
    async fn test_validate_resource_block_missing_config_nonsensitive() {
        let app = ConnectUtilApp::new().await.unwrap();
        let terraform = r#"
resource "confluent_connector" "test" {
  status = "RUNNING"
  environment {
    id = var.environment_id
  }
  kafka_cluster {
    id = var.kafka_cluster.id
  }
  config_sensitive = {}
}
"#;
        let body: Body = hcl::from_str(terraform).unwrap();
        let resource_block = body
            .blocks()
            .find(|b| {
                b.identifier() == "resource"
                    && b.labels().len() >= 2
                    && b.labels()[0].as_str() == "confluent_connector"
            })
            .unwrap();

        let result = app.validate_resource_block(resource_block.body(), "test");
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("missing 'config_nonsensitive'"));
    }

    #[tokio::test]
    async fn test_validate_terraform_structure_no_resources() {
        let app = ConnectUtilApp::new().await.unwrap();
        let terraform = r#"
variable "test" {
  default = "value"
}
"#;
        let result = app.validate_terraform_structure(terraform);
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("No connector configurations found"));
    }

    #[tokio::test]
    async fn test_validate_terraform_structure_invalid_hcl() {
        let app = ConnectUtilApp::new().await.unwrap();
        let terraform = r#"
resource "confluent_connector" "test" {
  status = "RUNNING"
  # Missing closing brace
"#;
        let result = app.validate_terraform_structure(terraform);
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("Failed to parse Terraform file"));
    }

    #[tokio::test]
    async fn test_list_plugins_all() {
        let mut app = ConnectUtilApp::new().await.unwrap();
        let result = app.list_plugins(None).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_list_plugins_filtered_source() {
        let mut app = ConnectUtilApp::new().await.unwrap();
        let result = app.list_plugins(Some("source".to_string())).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_list_plugins_filtered_sink() {
        let mut app = ConnectUtilApp::new().await.unwrap();
        let result = app.list_plugins(Some("sink".to_string())).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_list_plugins_invalid_filter() {
        let mut app = ConnectUtilApp::new().await.unwrap();
        let result = app.list_plugins(Some("invalid".to_string())).await;
        let error = result.unwrap_err();
        assert!(error.to_string().contains("Invalid filter type"));
    }

    #[tokio::test]
    async fn test_new() {
        let result = ConnectUtilApp::new().await;
        assert!(result.is_ok());
        let app = result.unwrap();
        // Just verify we can create the app
        assert!(matches!(app, ConnectUtilApp { .. }));
    }

    #[tokio::test]
    async fn test_generate_terraform_non_interactive() {
        let app = ConnectUtilApp::new().await.unwrap();
        let options = ConnectorOptions {
            name: Some("test-connector".to_string()),
            output: Some("test-output.tf".to_string()),
            ..ConnectorOptions::default()
        };

        // This test uses the non-interactive function
        let result = app.generate_terraform_non_interactive(options);
        assert!(result.is_ok());

        let terraform = result.unwrap();
        assert!(terraform.contains("test-connector"));
        assert!(terraform.contains("var.environment"));
    }

    #[tokio::test]
    async fn test_generate_terraform_non_interactive_missing_required() {
        let app = ConnectUtilApp::new().await.unwrap();
        let options = ConnectorOptions {
            name: None, // Missing required field
            output: Some("test-output.tf".to_string()),
            ..ConnectorOptions::default()
        };

        // This should fail because required fields are missing
        let result = app.generate_terraform_non_interactive(options);
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("Connector name is required"));
    }

    #[tokio::test]
    async fn test_add_connector_specific_config_mysql_cdc() {
        let _app = ConnectUtilApp::new().await.unwrap();
        let connector = ConnectorDefinition {
            name: "MySqlCdcSourceV2".to_string(),
            display_name: "MySQL CDC Source V2".to_string(),
            connector_class: "MySqlCdcSourceV2".to_string(),
            description: "MySQL CDC Source V2".to_string(),
            connector_type: ConnectorType::Source,
            required_configs: vec![],
            optional_configs: vec![],
            sensitive_configs: vec![],
        };

        let mut config_obj = Object::new();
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
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("database.ssl.mode")));
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("snapshot.mode")));
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("binlog.buffer.size")));
    }

    #[tokio::test]
    async fn test_generate_terraform_config_with_topics() {
        let _app = ConnectUtilApp::new().await.unwrap();
        let connector = ConnectorDefinition::get_connector_by_name("PostgresSink").unwrap();

        let options = TerraformConfigOptions {
            connector_name: "test-connector".to_string(),
            connector: connector.clone(),
            topics: vec!["topic1".to_string(), "topic2".to_string()],
            input_data_format: None,
            output_data_format: None,
        };

        let generator = TerraformGenerator;
        let result = generator.generate_connector_config(options);
        assert!(result.is_ok());
        let terraform = result.unwrap();

        // Check that topics are properly formatted with join() to flatten array
        assert!(terraform.contains("join(\",\", ["));
        assert!(terraform.contains("\"topic1\""));
        assert!(terraform.contains("\"topic2\""));
    }

    #[tokio::test]
    async fn test_generate_terraform_config_with_topic_prefix() {
        let _app = ConnectUtilApp::new().await.unwrap();
        let connector = ConnectorDefinition::get_connector_by_name("PostgresCdcSourceV2").unwrap();

        let options = TerraformConfigOptions {
            connector_name: "test-connector".to_string(),
            connector: connector.clone(),
            topics: vec!["topic1".to_string(), "topic2".to_string()],
            input_data_format: None,
            output_data_format: None,
        };

        let generator = TerraformGenerator;
        let result = generator.generate_connector_config(options);
        assert!(result.is_ok());
        let terraform = result.unwrap();

        // Check that topic.prefix is used for CDC connectors; it does not document `topics`.
        assert!(terraform.contains("\"topic.prefix\" = \"<REPLACE_WITH_TOPIC_PREFIX>\""));
        assert!(!terraform.contains("join(\",\", ["));
    }

    #[tokio::test]
    async fn test_generate_terraform_config_without_topics_sink() {
        let _app = ConnectUtilApp::new().await.unwrap();
        let connector = ConnectorDefinition::get_connector_by_name("PostgresSink").unwrap();

        let options = TerraformConfigOptions {
            connector_name: "test-connector".to_string(),
            connector: connector.clone(),
            topics: vec![],
            input_data_format: None,
            output_data_format: None,
        };

        let generator = TerraformGenerator;
        let result = generator.generate_connector_config(options);
        assert!(result.is_ok());
        let terraform = result.unwrap();

        // Check that placeholder is used for sink connectors
        assert!(terraform.contains("topics = \"<REPLACE_WITH_TOPIC_NAME>\""));
    }

    #[tokio::test]
    async fn test_generate_terraform_config_without_topics_source() {
        let _app = ConnectUtilApp::new().await.unwrap();
        let connector = ConnectorDefinition::get_connector_by_name("PostgresCdcSourceV2").unwrap();

        let options = TerraformConfigOptions {
            connector_name: "test-connector".to_string(),
            connector: connector.clone(),
            topics: vec![],
            input_data_format: None,
            output_data_format: None,
        };

        let generator = TerraformGenerator;
        let result = generator.generate_connector_config(options);
        assert!(result.is_ok());
        let terraform = result.unwrap();

        // Check that topic.prefix placeholder is used for source connectors
        assert!(terraform.contains("\"topic.prefix\" = \"<REPLACE_WITH_TOPIC_PREFIX>\""));
    }

    #[tokio::test]
    async fn test_generate_terraform_config_qa_environment() {
        let _app = ConnectUtilApp::new().await.unwrap();
        let connector = ConnectorDefinition::get_connector_by_name("PostgresSink").unwrap();

        let options = TerraformConfigOptions {
            connector_name: "test-connector".to_string(),
            connector: connector.clone(),
            topics: vec![],
            input_data_format: None,
            output_data_format: None,
        };

        let generator = TerraformGenerator;
        let result = generator.generate_connector_config(options);
        assert!(result.is_ok());
        let terraform = result.unwrap();

        // Check QA-specific values
        assert!(terraform.contains("resource \"confluent_connector\""));
        assert!(terraform.contains("status = var.status"));
        assert!(terraform.contains("environment {"));
        assert!(terraform.contains("kafka_cluster {"));
    }

    #[tokio::test]
    async fn test_generate_terraform_config_unknown_environment() {
        let _app = ConnectUtilApp::new().await.unwrap();
        let connector = ConnectorDefinition::get_connector_by_name("PostgresSink").unwrap();

        let options = TerraformConfigOptions {
            connector_name: "test-connector".to_string(),
            connector: connector.clone(),
            topics: vec![],
            input_data_format: None,
            output_data_format: None,
        };

        let generator = TerraformGenerator;
        let result = generator.generate_connector_config(options);
        assert!(result.is_ok());
        let terraform = result.unwrap();

        // Check that terraform is generated with resource format
        assert!(terraform.contains("resource \"confluent_connector\""));
        assert!(terraform.contains("status = var.status"));
        assert!(terraform.contains("environment {"));
        assert!(terraform.contains("kafka_cluster {"));
    }

    #[tokio::test]
    async fn test_validate_connector_file_not_found() {
        let mut app = ConnectUtilApp::new().await.unwrap();
        let result = app.validate_connector("nonexistent.tf").await;

        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("Configuration file not found"));
    }

    #[tokio::test]
    async fn test_validate_connector_commented_file() {
        let mut app = ConnectUtilApp::new().await.unwrap();

        // Create a temporary file with commented content
        let temp_dir = std::env::temp_dir();
        let temp_file = temp_dir.join("commented.tf");
        std::fs::write(
            &temp_file,
            r#"
        # module "test_connector" {
        #   config_sensitive = {
        #     "connection.password" = "secret_password"
        #   }
        #   config_nonsensitive = {
        #     "connector.class" = "PostgresSink"
        #     "connection.host" = "localhost"
        #   }
        # }
        "#,
        )
        .unwrap();

        let result = app.validate_connector(temp_file.to_str().unwrap()).await;
        assert!(result.is_ok());

        // Clean up
        std::fs::remove_file(&temp_file).unwrap();
    }

    #[tokio::test]
    async fn test_validate_connector_unknown_connector() {
        let mut app = strict(Platform::Cloud).await;

        // Create a temporary file with unknown connector
        let temp_dir = std::env::temp_dir();
        let temp_file = temp_dir.join("unknown.tf");
        std::fs::write(
            &temp_file,
            r#"
        module "test_connector" {
          status         = "RUNNING"
          environment_id = "env-1"
          kafka_cluster  = "lkc-1"
          config_sensitive = {
            "connection.password" = "secret_password"
          }
          config_nonsensitive = {
            "connector.class" = "UnknownConnector"
            "connection.host" = "localhost"
          }
        }
        "#,
        )
        .unwrap();

        let result = app.validate_connector(temp_file.to_str().unwrap()).await;
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("1 connector configuration(s) are invalid"));

        // Clean up
        std::fs::remove_file(&temp_file).unwrap();
    }

    #[tokio::test]
    async fn test_validate_connector_invalid_config() {
        let mut app = ConnectUtilApp::new().await.unwrap();

        // Create a temporary file with invalid config but valid Terraform structure
        let temp_dir = std::env::temp_dir();
        let temp_file = temp_dir.join("invalid.tf");
        std::fs::write(
            &temp_file,
            r#"
resource "confluent_connector" "test_connector" {
  status = "RUNNING"

  environment {
    id = var.environment_id
  }

  kafka_cluster {
    id = var.kafka_cluster.id
  }

  config_sensitive = {
    "connection.password" = "secret_password"
  }

  config_nonsensitive = {
    "connector.class" = "PostgresSink"
    "connection.host" = "localhost"
    # Missing required fields
  }

  lifecycle {
    ignore_changes = [
      config_nonsensitive["kafka.deployment.type"],
    ]
  }
}
        "#,
        )
        .unwrap();

        let result = app.validate_connector(temp_file.to_str().unwrap()).await;
        // This should succeed because the validation flow works even if config is invalid
        // The validation error is printed but doesn't cause the function to fail
        assert!(result.is_ok());

        // Clean up
        std::fs::remove_file(&temp_file).unwrap();
    }

    #[tokio::test]
    async fn test_add_connector_specific_config_postgres_source() {
        let _app = ConnectUtilApp::new().await.unwrap();
        let connector = ConnectorDefinition {
            name: "PostgreSQLSource".to_string(),
            display_name: "PostgreSQL Source".to_string(),
            connector_class: "PostgreSQLSource".to_string(),
            description: "PostgreSQL Source".to_string(),
            connector_type: ConnectorType::Source,
            required_configs: vec![],
            optional_configs: vec![],
            sensitive_configs: vec![],
        };

        let mut config_obj = Object::new();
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
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("connection.host")));
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("connection.port")));
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("ssl.mode")));
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("mode")));
    }

    #[tokio::test]
    async fn test_add_connector_specific_config_postgres_sink() {
        let _app = ConnectUtilApp::new().await.unwrap();
        let connector = ConnectorDefinition {
            name: "PostgresSink".to_string(),
            display_name: "PostgreSQL Sink".to_string(),
            connector_class: "PostgresSink".to_string(),
            description: "PostgreSQL Sink".to_string(),
            connector_type: ConnectorType::Sink,
            required_configs: vec![],
            optional_configs: vec![],
            sensitive_configs: vec![],
        };

        let mut config_obj = Object::new();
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
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("connection.host")));
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("connection.port")));
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("ssl.mode")));
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("insert.mode")));
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("pk.mode")));
    }

    #[tokio::test]
    async fn test_add_connector_specific_config_mysql_source() {
        let connector = ConnectorDefinition {
            name: "MySQLSource".to_string(),
            display_name: "MySQL Source".to_string(),
            connector_class: "MySQLSource".to_string(),
            description: "MySQL Source".to_string(),
            connector_type: ConnectorType::Source,
            required_configs: vec![],
            optional_configs: vec![],
            sensitive_configs: vec![],
        };

        let mut config_obj = Object::new();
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
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("connection.host")));
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("connection.port")));
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("ssl.mode")));
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("mode")));
    }

    #[tokio::test]
    async fn test_add_connector_specific_config_mysql_sink() {
        let connector = ConnectorDefinition {
            name: "MySQLSink".to_string(),
            display_name: "MySQL Sink".to_string(),
            connector_class: "MySQLSink".to_string(),
            description: "MySQL Sink".to_string(),
            connector_type: ConnectorType::Sink,
            required_configs: vec![],
            optional_configs: vec![],
            sensitive_configs: vec![],
        };

        let mut config_obj = Object::new();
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
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("connection.host")));
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("connection.port")));
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("ssl.mode")));
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("insert.mode")));
        assert!(config_obj.contains_key(&TerraformGenerator::make_object_key("pk.mode")));
    }

    #[tokio::test]
    async fn test_generate_terraform_config_sensitive_configs() {
        let _app = ConnectUtilApp::new().await.unwrap();
        let connector = ConnectorDefinition {
            name: "TestConnector".to_string(),
            display_name: "Test Connector".to_string(),
            connector_class: "TestConnector".to_string(),
            description: "Test Connector".to_string(),
            connector_type: ConnectorType::Source,
            required_configs: vec![],
            optional_configs: vec![],
            sensitive_configs: vec!["password".to_string(), "secret".to_string()],
        };

        let options = TerraformConfigOptions {
            connector_name: "test-connector".to_string(),
            connector: connector.clone(),
            topics: vec![],
            input_data_format: None,
            output_data_format: None,
        };

        let generator = TerraformGenerator;
        let result = generator.generate_connector_config(options);
        assert!(result.is_ok());
        let terraform = result.unwrap();

        // Check that sensitive configs are properly formatted
        assert!(terraform.contains("config_sensitive = {"));
        assert!(terraform.contains("password = \"<REPLACE_WITH_ACTUAL_VALUE>\""));
        assert!(terraform.contains("secret = \"<REPLACE_WITH_ACTUAL_VALUE>\""));
    }

    /// Validates `content` through the public entry point
    async fn validate(app: ConnectUtilApp, content: &str) -> Result<(), ConnectUtilError> {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), content).unwrap();
        let mut app = app;
        app.validate_connector(file.path().to_str().unwrap()).await
    }

    async fn strict(platform: Platform) -> ConnectUtilApp {
        ConnectUtilApp::new()
            .await
            .unwrap()
            .with_platform(platform)
            .with_strict(true)
    }

    fn datagen(extra: &str) -> String {
        format!(
            r#"
resource "confluent_connector" "c" {{
  status = "RUNNING"
  environment {{
    id = var.environment_id
  }}
  kafka_cluster {{
    id = var.kafka_cluster.id
  }}
  config_sensitive = {{}}
  config_nonsensitive = {{
    "connector.class"    = "DatagenSource"
    "name"               = "${{var.prefix}}-datagen"
    "kafka.topic"        = var.topics.orders.name
    "output.data.format" = local.formats.avro
    "tasks.max"          = 1
    {extra}
  }}
}}
"#
        )
    }

    #[tokio::test]
    async fn test_strict_accepts_references_in_required_and_enumerated_fields() {
        let result = validate(strict(Platform::Cloud).await, &datagen("")).await;
        assert!(result.is_ok(), "{result:?}");
    }

    #[tokio::test]
    async fn test_invalid_smt_only_fails_in_strict_mode() {
        let content = datagen(
            r#""transforms" = "route"
            "transforms.route.type" = "org.apache.kafka.connect.transforms.RegexRouter""#,
        );
        let lenient = ConnectUtilApp::new().await.unwrap();
        assert!(validate(lenient, &content).await.is_ok());

        let error = validate(strict(Platform::Cloud).await, &content)
            .await
            .unwrap_err();
        assert!(matches!(error, ConnectUtilError::Validation(_)));
    }

    #[tokio::test]
    async fn test_smt_with_nested_class_is_accepted() {
        let content = datagen(
            r#""transforms" = "mask"
            "transforms.mask.type" = "org.apache.kafka.connect.transforms.MaskField$Value"
            "transforms.mask.fields" = "ssn""#,
        );
        let result = validate(strict(Platform::Cloud).await, &content).await;
        assert!(result.is_ok(), "{result:?}");
    }

    #[tokio::test]
    async fn test_validate_oss_json() {
        let config = |url: &str| {
            format!(
                r#"{{"name": "jdbc", "config": {{
                    "connector.class": "io.confluent.connect.jdbc.JdbcSinkConnector",
                    "tasks.max": "1", "topics": "orders"{url},
                    "connection.password": "${{file:/secrets:password}}"}}}}"#
            )
        };
        let valid = config(r#", "connection.url": "jdbc:postgresql://db/x""#);
        let result = validate(strict(Platform::Oss).await, &valid).await;
        assert!(result.is_ok(), "{result:?}");
        assert!(validate(strict(Platform::Oss).await, &config(""))
            .await
            .is_err());
    }

    #[tokio::test]
    async fn test_oss_accepts_custom_plugins_but_not_cloud_classes() {
        let config = |class: &str| format!(r#"{{"name": "a", "connector.class": "{class}"}}"#);
        assert!(
            validate(strict(Platform::Oss).await, &config("com.example.MySource"))
                .await
                .is_ok()
        );
        assert!(
            validate(strict(Platform::Oss).await, &config("DatagenSource"))
                .await
                .is_err()
        );
    }

    #[test]
    fn test_unknown_connector_message_suggests_a_fix() {
        assert!(unknown_connector_message("AlloyDBSink").contains("'AlloyDbSink'"));
        assert!(
            unknown_connector_message("io.confluent.connect.jdbc.JdbcSinkConnector")
                .contains("--platform oss")
        );
        assert_eq!(unknown_connector_message("Nope"), "Unknown connector: Nope");
    }

    #[tokio::test]
    async fn test_generated_terraform_uses_only_documented_options() {
        let app = ConnectUtilApp::new().await.unwrap();
        let mut problems = Vec::new();
        for connector in ConnectorDefinition::get_all_connectors() {
            let terraform = TerraformGenerator
                .generate_connector_config(TerraformConfigOptions {
                    connector_name: "my-connector".to_string(),
                    connector: connector.clone(),
                    topics: vec![],
                    input_data_format: None,
                    output_data_format: None,
                })
                .unwrap();
            let configs = app.parse_terraform_configs(&terraform).unwrap();
            let config = &configs[0].config;
            let documented: Vec<&str> = connector
                .required_configs
                .iter()
                .chain(&connector.optional_configs)
                .map(|field| field.name.as_str())
                .collect();
            for key in config.keys() {
                if [
                    "connector.class",
                    "name",
                    "kafka.auth.mode",
                    "kafka.deployment.type",
                ]
                .contains(&key.as_str())
                {
                    continue;
                }
                if !documented.contains(&key.as_str()) {
                    problems.push(format!("{}: {key}", connector.name));
                }
            }
            if connector.name == "S3_SINK" {
                assert!(config.contains_key("output.data.format"));
                assert!(!config.contains_key("compression.codec"));
            }
        }
        assert!(
            problems.is_empty(),
            "{}",
            problems.iter().take(20).cloned().collect::<Vec<_>>().join(
                "
"
            )
        );
    }

    #[tokio::test]
    async fn test_generated_terraform_is_valid_for_every_connector() {
        let app = ConnectUtilApp::new().await.unwrap();
        let mut problems = Vec::new();
        for connector in ConnectorDefinition::get_all_connectors() {
            let terraform = TerraformGenerator
                .generate_connector_config(TerraformConfigOptions {
                    connector_name: "my-connector".to_string(),
                    connector: connector.clone(),
                    topics: vec![],
                    input_data_format: None,
                    output_data_format: None,
                })
                .unwrap();
            let configs = app.parse_terraform_configs(&terraform).unwrap();
            assert_eq!(configs.len(), 1);
            for error in app
                .check_config(&configs[0], Some(&connector), false)
                .errors
            {
                // Placeholders are for the user to replace.
                if !error.contains("<REPLACE_WITH_") {
                    problems.push(format!("{}: {error}", connector.name));
                }
            }
        }
        assert!(problems.is_empty(), "{}", problems.join("\n"));
    }

    #[tokio::test]
    async fn test_parse_every_kind_of_terraform_value() {
        let app = ConnectUtilApp::new().await.unwrap();
        let configs = app
            .parse_terraform_configs(
                r#"
resource "confluent_connector" "c" {
  config_nonsensitive = {
    "connector.class" = "DatagenSource"
    "string"          = "text"
    "number"          = 5
    "bool"            = true
    "null"            = null
    "array"           = ["a", "b"]
    "join"            = join(",", ["a", var.topic])
    "function"        = lower("A")
    "reference"       = var.topic
    "variable"        = topic
    "template"        = "${var.prefix}-x"
    "conditional"     = var.on ? "a" : "b"
  }
}
"#,
            )
            .unwrap();
        let config = &configs[0].config;
        assert_eq!(config["string"], "text");
        assert_eq!(config["number"], "5");
        assert_eq!(config["bool"], "true");
        assert_eq!(config["array"], "[a, b]");
        assert_eq!(config["join"], "a,${var.topic}");
        assert_eq!(config["reference"], "${var.topic}");
        assert_eq!(config["variable"], "var.topic");
        assert!(!config.contains_key("null"));
        for key in ["join", "function", "reference", "template", "conditional"] {
            assert!(is_unresolved(&config[key]), "{key}: {}", config[key]);
        }
    }

    #[tokio::test]
    async fn test_connector_class_must_be_a_literal() {
        let content = datagen("").replace("\"DatagenSource\"", "var.connector_class");
        let error = validate(ConnectUtilApp::new().await.unwrap(), &content)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("No connector configurations"));
    }

    fn connector(name: &str, config: &str) -> String {
        format!(
            r#"
resource "confluent_connector" "{name}" {{
  environment {{
    id = var.environment_id
  }}
  config_sensitive    = {{}}
  config_nonsensitive = {config}
}}
"#
        )
    }

    const DATAGEN: &str = r#"{
    "connector.class"    = "DatagenSource"
    "name"               = "a"
    "kafka.topic"        = "a"
    "output.data.format" = "AVRO"
    "quickstart"         = "ORDERS"
    "tasks.max"          = "1"
  }"#;

    #[test]
    fn test_parse_topics() {
        assert_eq!(parse_topics(" a, b.c ,,a ").unwrap(), ["a", "b.c"]);
        assert!(parse_topics("").unwrap().is_empty());
        for bad in ["a b", "..", "a,\"x\"", "${x}", &"a".repeat(250)] {
            assert!(parse_topics(bad).is_err(), "{bad}");
        }
    }

    fn sink_options() -> ConnectorOptions {
        ConnectorOptions {
            name: Some("my pg".to_string()),
            connector: Some("PostgresSink".to_string()),
            ..ConnectorOptions::default()
        }
    }

    #[tokio::test]
    async fn test_render_uses_every_option() {
        let app = ConnectUtilApp::new().await.unwrap();
        let setting = |name: &str, value: &str| (name.to_string(), value.to_string());
        let terraform = app
            .render(ConnectorOptions {
                topics: vec!["a".to_string(), "b".to_string()],
                input_format: Some(DataFormat::JsonSr),
                settings: vec![
                    setting("tasks.max", "3"),
                    setting("connection.host", "local.db.host"),
                    setting("connection.password", "var.pg_password"),
                    setting("table.name.format", "${topic}"),
                ],
                ..sink_options()
            })
            .unwrap();
        for part in [
            "resource \"confluent_connector\" \"my_pg\"",
            "name = \"my pg\"",
            "\"input.data.format\" = \"JSON_SR\"",
            "\"tasks.max\" = \"3\"",
            "\"connection.host\" = local.db.host",
            "\"connection.password\" = var.pg_password",
            // `${topic}` is for the connector, so Terraform must not evaluate it.
            "\"table.name.format\" = \"$${topic}\"",
            "\"kafka.service.account.id\" = var.service_account_id",
        ] {
            assert!(terraform.contains(part), "{part} not in {terraform}");
        }
        let configs = app.parse_terraform_configs(&terraform).unwrap();
        assert_eq!(configs[0].config["topics"], "a,b");
        assert!(configs[0]
            .sensitive_config
            .contains_key("connection.password"));
    }

    #[tokio::test]
    async fn test_render_rejects_what_the_connector_does_not_have() {
        let app = ConnectUtilApp::new().await.unwrap();
        let set = |name: &str, value: &str| ConnectorOptions {
            settings: vec![(name.to_string(), value.to_string())],
            ..sink_options()
        };
        for (options, message) in [
            (set("tasks.maxx", "1"), "did you mean 'tasks.max'?"),
            (set("tasks.maxx", "var.x"), "did you mean 'tasks.max'?"),
            (set("pk.mode", "nope"), "Invalid value 'nope'"),
            (
                ConnectorOptions {
                    output_format: Some(DataFormat::Avro),
                    ..sink_options()
                },
                "does not have an 'output.data.format'",
            ),
            (
                ConnectorOptions {
                    connector: Some("DatagenSource".to_string()),
                    topics: vec!["a".to_string()],
                    ..sink_options()
                },
                "does not have a 'topics' option",
            ),
            (
                ConnectorOptions {
                    connector: Some("postgressink".to_string()),
                    ..sink_options()
                },
                "Did you mean 'PostgresSink'?",
            ),
        ] {
            let error = app.render(options).unwrap_err().to_string();
            assert!(error.contains(message), "{error}");
        }
    }

    #[tokio::test]
    async fn test_generate_does_not_replace_a_file_unless_forced() {
        let mut app = ConnectUtilApp::new().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.tf").to_string_lossy().to_string();
        let options = |force| ConnectorOptions {
            output: Some(path.clone()),
            force,
            ..sink_options()
        };
        app.generate(options(false)).await.unwrap();
        std::fs::write(&path, "mine").unwrap();
        let error = app.generate(options(false)).await.unwrap_err();
        assert!(error.to_string().contains("--force"));
        assert!(write_file(&path, "x", false).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "mine");
        app.generate(options(true)).await.unwrap();
        assert_ne!(std::fs::read_to_string(&path).unwrap(), "mine");
    }

    #[tokio::test]
    async fn test_an_unknown_class_does_not_hide_later_connectors() {
        let content = connector("a", r#"{ "connector.class" = "Nope" }"#)
            + &connector("b", r#"{ "connector.class" = "AlsoNope" }"#);
        assert!(validate(ConnectUtilApp::new().await.unwrap(), &content)
            .await
            .is_ok());
        let error = validate(strict(Platform::Cloud).await, &content)
            .await
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("2 connector configuration(s) are invalid"));
    }

    #[tokio::test]
    async fn test_custom_connectors_are_accepted() {
        for config in [
            r#"{
    "confluent.connector.type"   = "CUSTOM"
    "confluent.custom.plugin.id" = "custom-plugin-123456"
    "name"                       = "a"
  }"#,
            r#"{
    "confluent.custom.plugin.id" = confluent_custom_connector_plugin.a.id
    "connector.class"            = confluent_custom_connector_plugin.a.connector_class
  }"#,
        ] {
            let result =
                validate(strict(Platform::Cloud).await, &connector("custom", config)).await;
            assert!(result.is_ok(), "{result:?}");
        }
    }

    #[tokio::test]
    async fn test_hard_coded_secrets_give_a_warning_without_the_value() {
        let config = |settings: &[(&str, &str)], sensitive: &[(&str, &str)]| {
            let map = |pairs: &[(&str, &str)]| {
                pairs
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect()
            };
            ConnectorConfig {
                name: "a".to_string(),
                connector_class: "io.confluent.connect.jdbc.JdbcSinkConnector".to_string(),
                config: map(settings),
                sensitive_config: map(sensitive),
            }
        };
        let oss = strict(Platform::Oss).await;
        let definition = ConnectorDefinition::get_platform_connector(
            Platform::Oss,
            "io.confluent.connect.jdbc.JdbcSinkConnector",
        );
        let warnings = |value: &str| {
            let config = config(&[("connection.password", value)], &[]);
            oss.hard_coded_secret_warnings(&config, definition.as_ref())
        };
        assert_eq!(warnings("HUNTER2").len(), 1);
        assert!(!warnings("HUNTER2")[0].contains("HUNTER2"));
        for fine in ["", "${file:/secrets:password}", "<REPLACE_WITH_PASSWORD>"] {
            assert!(warnings(fine).is_empty(), "{fine}");
        }

        let cloud = strict(Platform::Cloud).await;
        let config = config(&[], &[("b", "HUNTER2"), ("a", "x"), ("c", "${var.secret}")]);
        let warnings = cloud.hard_coded_secret_warnings(&config, None);
        assert_eq!(warnings.len(), 2);
        assert!(warnings[0].starts_with("'a' is hard-coded"));
        assert!(warnings[1].starts_with("'b' is hard-coded"));
    }

    #[tokio::test]
    async fn test_strict_fails_when_a_connector_is_skipped() {
        let good = connector("good", DATAGEN);
        let result = validate(strict(Platform::Cloud).await, &good).await;
        assert!(result.is_ok(), "{result:?}");

        for unreadable in [
            "var.config",
            "merge(var.a, var.b)",
            r#"{ "connector.class" = var.class }"#,
            r#"{ "name" = "a" }"#,
        ] {
            let content = good.clone() + &connector("hidden", unreadable);
            let app = ConnectUtilApp::new().await.unwrap();
            let skipped = app.parse_terraform(&content).unwrap().skipped;
            assert_eq!(skipped.len(), 1, "{unreadable}");
            assert_eq!(skipped[0].0, "hidden");

            assert!(validate(app, &content).await.is_ok(), "{unreadable}");
            let error = validate(strict(Platform::Cloud).await, &content)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("could not be checked"));
        }
    }

    #[tokio::test]
    async fn test_modules_without_connector_settings_are_not_reported() {
        let app = ConnectUtilApp::new().await.unwrap();
        let content = "module \"network\" {\n  source = \"./network\"\n}\n";
        let parsed = app.parse_terraform(content).unwrap();
        assert!(parsed.skipped.is_empty() && parsed.connectors.is_empty());
    }

    #[tokio::test]
    async fn test_merge_and_locals_are_followed() {
        let app = ConnectUtilApp::new().await.unwrap();
        let locals = format!("locals {{\n  base = {DATAGEN}\n  loop = local.loop\n}}\n");
        let merged = r#"merge(local.base, (merge({ "auto.restart.on.user.error" = "NOPE" }, { "name" = "b" })))"#;
        let content = locals.clone() + &connector("c", merged);

        let parsed = app.parse_terraform(&content).unwrap();
        assert!(!parsed.connectors[0].partial);
        let config = &parsed.connectors[0].config.config;
        assert_eq!(config["name"], "b", "later arguments win");
        assert_eq!(config["kafka.topic"], "a");
        assert!(validate(strict(Platform::Cloud).await, &content)
            .await
            .is_err());

        let circular = locals + &connector("c", "local.loop");
        assert_eq!(app.parse_terraform(&circular).unwrap().skipped.len(), 1);
    }

    #[tokio::test]
    async fn test_partly_known_settings_are_checked_without_reporting_missing_ones() {
        let app = ConnectUtilApp::new().await.unwrap();
        let check = |config: &str| {
            let parsed = app.parse_terraform(&connector("c", config)).unwrap();
            assert!(parsed.connectors[0].partial);
            let config = &parsed.connectors[0].config;
            let definition = ConnectorDefinition::get_connector_by_name(&config.connector_class);
            app.check_config(config, definition.as_ref(), true)
        };

        let report = check(r#"merge(var.common, { "connector.class" = "PostgresSink" })"#);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(report.warnings.len(), 1);

        let report = check(
            r#"merge(var.common, { "connector.class" = "PostgresSink", "pk.mode" = "NOPE" })"#,
        );
        assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
    }

    #[tokio::test]
    async fn test_parse_errors_do_not_show_the_source() {
        let app = ConnectUtilApp::new().await.unwrap();
        for line in [
            r#""kafka.api.secret" "HUNTER2""#,
            r#""kafka.api.secret" = "HUNTER2" oops"#,
            r#""kafka.api.secret" = "HUNTER2\/""#,
            r#""kafka.api.secret" = "HUNTER2"#,
        ] {
            let content = format!(
                "resource \"confluent_connector\" \"c\" {{\n  config_sensitive = {{\n    {line}\n  }}\n}}\n"
            );
            let error = app.parse_terraform(&content).unwrap_err();
            for text in [error.to_string(), format!("{error:?}")] {
                assert!(!text.contains("HUNTER2"), "{text}");
                assert!(text.contains("line "), "{text}");
            }
        }
    }

    #[tokio::test]
    async fn test_config_block_that_is_not_a_map_is_ignored() {
        let app = ConnectUtilApp::new().await.unwrap();
        let configs = app
            .parse_terraform_configs("module \"c\" {\n  config_nonsensitive = var.config\n}\n")
            .unwrap();
        assert!(configs.is_empty());
    }

    #[tokio::test]
    async fn test_oss_reports_a_missing_name_once() {
        let class = "io.confluent.connect.oracle.xstream.cdc.OracleXStreamSourceConnector";
        let definition = ConnectorDefinition::get_platform_connector(Platform::Oss, class).unwrap();
        // Both the catalog and the framework checks require it.
        assert!(definition.required_configs.iter().any(|f| f.name == "name"));

        let configs =
            kafka_connect::parse(&format!(r#"{{"connector.class": "{class}"}}"#)).unwrap();
        let report =
            strict(Platform::Oss)
                .await
                .check_config(&configs[0], Some(&definition), false);
        let missing_name = "Missing required configuration: name";
        assert_eq!(
            report.errors.iter().filter(|e| *e == missing_name).count(),
            1
        );
    }

    #[tokio::test]
    async fn hardcoded_password_in_json_config_gives_warning_without_value() {
        let app = ConnectUtilApp::new()
            .await
            .unwrap()
            .with_platform(Platform::Oss);
        let class = "io.confluent.connect.jdbc.JdbcSinkConnector";
        let definition = ConnectorDefinition::get_platform_connector(Platform::Oss, class).unwrap();
        let mut values: HashMap<String, String> = definition
            .required_configs
            .iter()
            .map(|field| (field.name.clone(), "${var.value}".to_string()))
            .collect();
        values.insert("connector.class".to_string(), class.to_string());
        values.insert("name".to_string(), "jdbc".to_string());
        values.insert(
            "connection.password".to_string(),
            "PlaintextSecret123".to_string(),
        );
        let config = ConnectorConfig {
            name: "jdbc".to_string(),
            connector_class: class.to_string(),
            config: values.clone(),
            sensitive_config: HashMap::new(),
        };
        let report = app.check_config(&config, Some(&definition), false);
        let warnings = report.warnings.join("\n");
        assert!(warnings.contains("connection.password"), "{warnings}");
        assert!(
            warnings.contains("var.*") && warnings.contains("${file:"),
            "{warnings}"
        );
        assert!(!warnings.contains("PlaintextSecret123"), "{warnings}");

        values.insert(
            "connection.password".to_string(),
            "${file:/secrets:password}".to_string(),
        );
        let config = ConnectorConfig {
            name: "jdbc".to_string(),
            connector_class: class.to_string(),
            config: values,
            sensitive_config: HashMap::new(),
        };
        let warnings = app
            .check_config(&config, Some(&definition), false)
            .warnings
            .join("\n");
        assert!(!warnings.contains("connection.password"), "{warnings}");
    }

    #[tokio::test]
    async fn hardcoded_value_in_sensitive_block_gives_warning_without_value() {
        let app = ConnectUtilApp::new().await.unwrap();
        let definition = ConnectorDefinition::get_connector_by_name("PostgresSink").unwrap();
        let mut values: HashMap<String, String> = definition
            .required_configs
            .iter()
            .map(|field| (field.name.clone(), "${var.value}".to_string()))
            .collect();
        values.insert("connector.class".to_string(), "PostgresSink".to_string());
        values.insert("name".to_string(), "pg".to_string());
        let config = ConnectorConfig {
            name: "pg".to_string(),
            connector_class: "PostgresSink".to_string(),
            config: values.clone(),
            sensitive_config: HashMap::from([(
                "connection.password".to_string(),
                "SensitiveLiteral456".to_string(),
            )]),
        };
        let report = app.check_config(&config, Some(&definition), false);
        let warnings = report.warnings.join("\n");
        assert!(warnings.contains("connection.password"), "{warnings}");
        assert!(
            warnings.contains("var.*") && warnings.contains("${file:"),
            "{warnings}"
        );
        assert!(!warnings.contains("SensitiveLiteral456"), "{warnings}");

        let config = ConnectorConfig {
            name: "pg".to_string(),
            connector_class: "PostgresSink".to_string(),
            config: values,
            sensitive_config: HashMap::from([(
                "connection.password".to_string(),
                "${var.password}".to_string(),
            )]),
        };
        let warnings = app
            .check_config(&config, Some(&definition), false)
            .warnings
            .join("\n");
        assert!(!warnings.contains("connection.password"), "{warnings}");
    }
}
