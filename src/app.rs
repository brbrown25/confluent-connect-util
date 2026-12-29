use crate::connectors::catalog_entry;
use crate::describe;
use crate::error::ConnectUtilError;
use crate::files;
use crate::kafka_connect;
use crate::report::{
    find_key, line_at, line_in_message, option_in, ConnectorResult, FileResult, Finding, Format,
    Results,
};
use crate::smt::{self, SmtContext};
use crate::terraform::TerraformGenerator;
use crate::terraform_json;
use crate::types::{
    ConnectorConfig, ConnectorDefinition, ConnectorOptions, ConnectorType, DataFormat, Platform,
    TerraformConfigOptions, TerraformExtras,
};
use crate::validation::{is_placeholder, is_unresolved, Report};
use dialoguer::{theme::ColorfulTheme, FuzzySelect, Input, Select};
use hcl::{expr::TraversalOperator, Body, Expression};
use hcl_edit::Span;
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
    skipped: Vec<(String, &'static str, Place)>,
}

/// Where a connector is in a Terraform file.
#[derive(Debug, Clone, Default)]
struct Place {
    /// Its number among the top-level blocks.
    block: usize,
    /// What is wrong with the block around the settings.
    problem: Option<String>,
}

#[derive(Debug)]
struct ParsedConnector {
    config: ConnectorConfig,
    /// Some settings are only known to Terraform, so absent ones cannot be reported as missing.
    partial: bool,
    place: Place,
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
    skip_unrelated: bool,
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

    /// Leaves out files without connectors instead of treating them as an error
    pub fn with_skip_unrelated(mut self, skip_unrelated: bool) -> Self {
        self.skip_unrelated = skip_unrelated;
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

    /// Validates one file or directory, and prints the result for people
    pub async fn validate_connector(&mut self, path: &str) -> Result<(), ConnectUtilError> {
        self.validate_paths(&[path.to_string()], Format::Text).await
    }

    /// Validates files and directories: Terraform for Confluent Cloud, JSON for self-managed
    /// Kafka Connect. `-` reads standard input.
    ///
    /// Prints the results. Invalid connectors are only returned as an error in strict mode.
    pub async fn validate_paths(
        &mut self,
        paths: &[String],
        format: Format,
    ) -> Result<(), ConnectUtilError> {
        let results = self.check_paths(paths);
        print!("{}", results.render(format)?);
        results.outcome(self.strict)
    }

    /// Validates files and directories without printing anything
    pub fn check_paths(&self, paths: &[String]) -> Results {
        let mut results = Results::default();
        let mut add = |path: &str, content: Result<String, ConnectUtilError>| {
            let unrelated = content
                .as_ref()
                .is_ok_and(|text| !files::mentions_connectors(text, self.platform));
            if !(self.skip_unrelated && unrelated) {
                results.files.push(self.check_file(path, content));
            }
        };
        let mut directories = Vec::new();
        for path in paths {
            if path == files::STDIN {
                let content = std::io::read_to_string(std::io::stdin()).map_err(Into::into);
                add("<stdin>", content);
            } else if Path::new(path).is_dir() {
                directories.extend(self.check_directory(path));
            } else if !Path::new(path).exists() {
                let error = ConnectUtilError::Config("file not found".to_string());
                add(path, Err(error));
            } else {
                let content = std::fs::read_to_string(path).map_err(Into::into);
                add(path, content);
            }
        }
        results.files.extend(directories);
        results
    }

    fn check_directory(&self, dir: &str) -> Vec<FileResult> {
        let paths = match files::find(Path::new(dir), self.platform) {
            Ok(paths) => paths,
            Err(error) => return vec![unreadable(dir, &error.into())],
        };
        let found: Vec<FileResult> = paths
            .into_iter()
            .filter_map(|path| {
                let name = path.to_string_lossy().to_string();
                let content = std::fs::read_to_string(&path).map_err(ConnectUtilError::from);
                let relevant = content
                    .as_ref()
                    .map_or(true, |text| files::mentions_connectors(text, self.platform));
                relevant.then(|| self.read_file(&name, content))
            })
            .filter(|file| file.error.is_some() || !file.connectors.is_empty())
            .collect();
        if found.is_empty() && !self.skip_unrelated {
            let error = ConnectUtilError::Config("no connector configurations found".to_string());
            return vec![unreadable(dir, &error)];
        }
        found
    }

    /// Like `read_file`, but it is an error if the file has no connectors.
    fn check_file(&self, path: &str, content: Result<String, ConnectUtilError>) -> FileResult {
        let commented_out = content.as_ref().is_ok_and(|content| {
            let mut lines = content.lines().map(str::trim).filter(|l| !l.is_empty());
            lines.all(|line| line.starts_with('#') || line.starts_with("//"))
        });
        let file = self.read_file(path, content);
        if file.error.is_none()
            && file.connectors.is_empty()
            && !commented_out
            && !self.skip_unrelated
        {
            let error = ConnectUtilError::Config("no connector configurations found".to_string());
            return unreadable(path, &error);
        }
        file
    }

    fn read_file(&self, path: &str, content: Result<String, ConnectUtilError>) -> FileResult {
        let connectors = content.and_then(|content| match self.platform {
            Platform::Cloud => self.check_terraform(path, &content),
            Platform::Oss => self.check_json(&content),
        });
        match connectors {
            Ok(connectors) => FileResult {
                path: path.to_string(),
                error: None,
                connectors,
            },
            Err(error) => unreadable(path, &error),
        }
    }

    fn check_json(&self, content: &str) -> Result<Vec<ConnectorResult>, ConnectUtilError> {
        let configs = kafka_connect::parse(content)?;
        let mut start = 0;
        Ok(configs
            .iter()
            .map(|config| {
                // The connectors are in file order, so look for each one after the last.
                let class = format!("\"{}\"", config.connector_class);
                let class_at = content[start..].find(&class).map(|at| start + at);
                let range = if configs.len() == 1 {
                    (0, content.len())
                } else {
                    let end = class_at.map_or(content.len(), |at| at + class.len());
                    (start, end)
                };
                start = range.1.min(content.len());
                self.check_connector(config, false, None, content, range, None)
            })
            .collect())
    }

    fn check_terraform(
        &self,
        path: &str,
        content: &str,
    ) -> Result<Vec<ConnectorResult>, ConnectUtilError> {
        let is_json = files::is_terraform_json(path)
            || (path == "<stdin>" && content.trim_start().starts_with('{'));
        let body = if is_json {
            terraform_json::parse(content)?
        } else {
            parse_hcl(content)?
        };
        let parsed = self.read_terraform(&body);

        // The position of each top-level block. JSON has none, so look for the resource name.
        let ranges: Vec<(usize, usize)> = content
            .parse::<hcl_edit::structure::Body>()
            .map(|body| {
                body.blocks()
                    .map(|block| block.span().map_or((0, 0), |span| (span.start, span.end)))
                    .collect()
            })
            .unwrap_or_default();
        let range = |name: &str, place: &Place| match ranges.get(place.block) {
            Some(range) if !is_json => *range,
            _ => {
                let start = find_key(content, 0, content.len(), name).unwrap_or(0);
                (start, content.len())
            }
        };

        let mut results: Vec<(usize, ConnectorResult)> = Vec::new();
        for ParsedConnector {
            config,
            partial,
            place,
        } in &parsed.connectors
        {
            let range = range(&config.name, place);
            let problem = place.problem.as_deref();
            let line = Some(line_at(content, range.0));
            results.push((
                place.block,
                self.check_connector(config, *partial, problem, content, range, line),
            ));
        }
        for (name, reason, place) in &parsed.skipped {
            let line = Some(line_at(content, range(name, place).0));
            let errors = place.problem.iter().map(|problem| Finding {
                message: problem.clone(),
                option: None,
                line,
            });
            results.push((
                place.block,
                ConnectorResult {
                    name: name.clone(),
                    line,
                    skipped: Some(reason.to_string()),
                    errors: errors.collect(),
                    ..ConnectorResult::default()
                },
            ));
        }
        results.sort_by_key(|(block, _)| *block);
        Ok(results.into_iter().map(|(_, result)| result).collect())
    }

    /// Checks one connector, and finds the line of each problem between the offsets in `range`
    fn check_connector(
        &self,
        config: &ConnectorConfig,
        partial: bool,
        problem: Option<&str>,
        content: &str,
        range: (usize, usize),
        line: Option<usize>,
    ) -> ConnectorResult {
        let definition =
            ConnectorDefinition::get_platform_connector(self.platform, &config.connector_class);
        let mut report = self.check_config(config, definition.as_ref(), partial);
        if let Some(problem) = problem {
            report.error(problem);
        }

        let line_of = |key: &str| {
            find_key(content, range.0, range.1, key).map(|offset| line_at(content, offset))
        };
        let line = line.or_else(|| line_of("connector.class"));
        let findings = |messages: Vec<String>| -> Vec<Finding> {
            messages
                .into_iter()
                .map(|message| {
                    let options = config.config.keys().chain(config.sensitive_config.keys());
                    let option = option_in(&message, options).map(str::to_string);
                    Finding {
                        // Options from `locals` or `merge` can be outside of the block.
                        line: option.as_deref().and_then(line_of).or(line),
                        option,
                        message,
                    }
                })
                .collect()
        };
        ConnectorResult {
            name: config.name.clone(),
            class: Some(config.connector_class.clone()),
            line,
            skipped: None,
            errors: findings(report.errors),
            warnings: findings(report.warnings),
        }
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

        let mut unfinished: Vec<&String> = all_config
            .iter()
            .filter(|(_, value)| is_placeholder(value))
            .map(|(name, _)| name)
            .collect();
        unfinished.sort_unstable();
        for name in unfinished {
            // Not the value, which can be part of a secret.
            report.error(format!("'{name}' still has a placeholder to replace"));
        }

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
            !value.trim().is_empty() && !is_unresolved(value) && !is_placeholder(value)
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

    /// Extracts all connector configurations
    fn read_terraform(&self, body: &Body) -> ParsedTerraform {
        let locals = locals(body);
        let mut parsed = ParsedTerraform::default();
        for (index, block) in body.blocks().enumerate() {
            let labels = block.labels();
            let is_module = block.identifier() == "module";
            let name = match (block.identifier(), labels) {
                ("resource", [kind, name, ..]) if kind.as_str() == "confluent_connector" => name,
                // Legacy module blocks take the same two maps
                ("module", [name, ..]) => name,
                _ => continue,
            };
            let name = name.as_str().to_string();
            let structure = if is_module {
                self.validate_module_block(block.body(), &name)
            } else {
                self.validate_resource_block(block.body(), &name)
            };
            let place = Place {
                block: index,
                problem: structure.err().map(|error| match error {
                    ConnectUtilError::Config(message) => {
                        message.trim_start_matches("❌ ").to_string()
                    }
                    error => error.to_string(),
                }),
            };
            let attribute = |key: &str| block.body().attributes().find(|attr| attr.key() == key);
            let Some(nonsensitive) = attribute("config_nonsensitive") else {
                // Other modules have nothing to do with connectors. A connector resource without
                // the attribute is reported by the structure check.
                if !is_module {
                    parsed
                        .skipped
                        .push((name, "it has no config_nonsensitive", place));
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
                    place,
                }),
                Some(class) if !is_unresolved(class) => parsed.connectors.push(ParsedConnector {
                    config: ConnectorConfig {
                        name,
                        connector_class: class.clone(),
                        config: config.values,
                        sensitive_config,
                    },
                    partial: config.partial,
                    place,
                }),
                Some(_) => {
                    parsed
                        .skipped
                        .push((name, "connector.class is not a literal value", place))
                }
                None if config.partial => parsed.skipped.push((
                    name,
                    "config_nonsensitive is not a literal map, so connector.class is unknown",
                    place,
                )),
                None => parsed
                    .skipped
                    .push((name, "connector.class is missing", place)),
            }
        }

        parsed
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

    /// Prints the options of one connector
    pub async fn describe(&self, class: &str) -> Result<(), ConnectUtilError> {
        print!("{}", self.render_description(class)?);
        Ok(())
    }

    fn render_description(&self, class: &str) -> Result<String, ConnectUtilError> {
        match catalog_entry(self.platform, class) {
            Some(entry) => Ok(describe::render(entry)),
            None => Err(ConnectUtilError::Config(match self.platform {
                Platform::Cloud => unknown_connector_message(class),
                Platform::Oss if catalog_entry(Platform::Cloud, class).is_some() => format!(
                    "Unknown connector: {class}. It is a Confluent Cloud connector; use --platform cloud"
                ),
                Platform::Oss => format!("Unknown connector: {class}"),
            })),
        }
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

/// The result for a file that could not be read
fn unreadable(path: &str, error: &ConnectUtilError) -> FileResult {
    let detail = match error {
        ConnectUtilError::Config(message) => message.clone(),
        error => error.to_string(),
    };
    FileResult {
        path: path.to_string(),
        error: Some(Finding {
            message: format!("{path}: {detail}"),
            option: None,
            line: line_in_message(&detail),
        }),
        connectors: vec![],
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

        fn parse_terraform(&self, content: &str) -> Result<ParsedTerraform, ConnectUtilError> {
            Ok(self.read_terraform(&parse_hcl(content)?))
        }

        /// The first problem with the blocks around the settings
        fn validate_terraform_structure(&self, content: &str) -> Result<(), ConnectUtilError> {
            let parsed = self.parse_terraform(content)?;
            let places = parsed.connectors.iter().map(|c| &c.place);
            match places
                .chain(parsed.skipped.iter().map(|(_, _, place)| place))
                .find_map(|place| place.problem.clone())
            {
                Some(problem) => Err(ConnectUtilError::Config(problem)),
                None => Ok(()),
            }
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
        let terraform = r#"
variable "test" {
  default = "value"
}
"#;
        let result = validate(ConnectUtilApp::new().await.unwrap(), terraform).await;
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("no connector configurations found"));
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
            .contains("nonexistent.tf: file not found"));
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

    #[tokio::test]
    async fn test_describe_prints_known_connectors_only() {
        let app = ConnectUtilApp::default();
        assert!(app.describe("PostgresSink").await.is_ok());
        let error = app.describe("Nope").await.unwrap_err();
        assert!(error.to_string().ends_with("Unknown connector: Nope"));
    }

    #[test]
    fn test_describe_uses_the_platform() {
        let jdbc = "io.confluent.connect.jdbc.JdbcSinkConnector";
        let cloud = ConnectUtilApp::default();
        let oss = ConnectUtilApp::default().with_platform(Platform::Oss);
        assert!(cloud
            .render_description("PostgresSink")
            .unwrap()
            .contains("Class: PostgresSink\n"));
        assert!(oss.render_description(jdbc).unwrap().contains(jdbc));

        let error = |app: &ConnectUtilApp, class| app.render_description(class).unwrap_err();
        assert!(error(&cloud, jdbc).to_string().contains("--platform oss"));
        assert!(error(&cloud, "postgres_sink")
            .to_string()
            .contains("'PostgresSink'"));
        assert!(error(&oss, "PostgresSink")
            .to_string()
            .contains("--platform cloud"));
        assert!(error(&oss, "Nope")
            .to_string()
            .ends_with("Unknown connector: Nope"));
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
                if !error.contains("still has a placeholder") {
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
        assert!(validate(ConnectUtilApp::new().await.unwrap(), &content)
            .await
            .is_ok());
        let error = validate(strict(Platform::Cloud).await, &content)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("could not be checked"));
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

    fn write(dir: &tempfile::TempDir, name: &str, content: &str) -> String {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        path.to_string_lossy().to_string()
    }

    #[tokio::test]
    async fn test_directories_are_searched_and_other_files_ignored() {
        let app = strict(Platform::Cloud).await;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_string_lossy().to_string();
        write(&dir, "variables.tf", "variable \"a\" {}\n");
        write(&dir, "broken-but-unrelated.tf", "variable {{{\n");
        write(
            &dir,
            "output.tf",
            "output \"a\" {\n  value = confluent_connector.a.id\n}\n",
        );

        let error = app.check_paths(std::slice::from_ref(&root)).outcome(false);
        assert!(error.unwrap_err().to_string().contains("no connector"));

        write(&dir, "a.tf", &connector("good", DATAGEN));
        write(
            &dir,
            "sub/b.tf",
            &connector("bad", r#"{ "connector.class" = "Nope" }"#),
        );
        let results = app.check_paths(std::slice::from_ref(&root));
        assert_eq!(results.files.len(), 2);
        assert!(results.outcome(false).is_ok());
        assert!(results.outcome(true).is_err());

        // pre-commit passes every changed file.
        let unrelated = dir
            .path()
            .join("variables.tf")
            .to_string_lossy()
            .to_string();
        assert!(app
            .check_paths(std::slice::from_ref(&unrelated))
            .outcome(false)
            .is_err());
        let lenient = strict(Platform::Cloud).await.with_skip_unrelated(true);
        let results = lenient.check_paths(std::slice::from_ref(&unrelated));
        assert!(results.files.is_empty() && results.outcome(true).is_ok());
        let missing = lenient.check_paths(&["missing.tf".to_string()]);
        assert!(missing.outcome(false).is_err());

        // One unreadable file does not hide the others.
        let missing = dir.path().join("missing.tf").to_string_lossy().to_string();
        let results = app.check_paths(&[missing, root]);
        assert_eq!(results.files.len(), 3);
        assert!(results.outcome(false).is_err());
    }

    #[tokio::test]
    async fn test_oss_directories_ignore_other_json() {
        let app = strict(Platform::Oss).await;
        let dir = tempfile::tempdir().unwrap();
        write(&dir, "package.json", r#"{"name": "x"}"#);
        write(&dir, "tsconfig.json", "// not JSON\n{}");
        write(
            &dir,
            "c.json",
            "[{\"name\": \"a\",\n\"connector.class\": \"com.example.A\",\n\"tasks.max\": \"x\"},\n{\"name\": \"b\",\n\"connector.class\": \"com.example.B\",\n\"tasks.max\": \"y\"}]",
        );
        let results = app.check_paths(&[dir.path().to_string_lossy().to_string()]);
        assert_eq!(results.files.len(), 1);
        let connectors = &results.files[0].connectors;
        assert_eq!(connectors[0].line, Some(2));
        assert_eq!(connectors[1].line, Some(5));
    }

    #[tokio::test]
    async fn test_problems_have_line_numbers() {
        let app = strict(Platform::Cloud).await;
        let dir = tempfile::tempdir().unwrap();
        let content = format!(
            "# comment\n{}{}",
            connector("first", DATAGEN).trim_start(),
            connector("second", &DATAGEN.replace("\"1\"", "\"x\"")).trim_start()
        );
        let path = write(&dir, "a.tf", &content);
        let results = app.check_paths(&[path]);
        let connectors = &results.files[0].connectors;
        assert_eq!(connectors[0].line, Some(2));
        let error = &connectors[1].errors[0];
        assert_eq!(error.option.as_deref(), Some("tasks.max"));
        let line = content.lines().nth(error.line.unwrap() - 1).unwrap();
        assert!(line.contains("\"tasks.max\"          = \"x\""), "{line}");
        assert!(error.line > connectors[1].line);

        let path = write(&dir, "b.tf", "a = 1\nb = {\n  c d\n}\n");
        let results = app.check_paths(&[path]);
        assert_eq!(results.files[0].error.as_ref().unwrap().line, Some(3));
    }

    #[tokio::test]
    async fn test_terraform_json_is_checked_like_hcl() {
        let app = strict(Platform::Cloud).await;
        let dir = tempfile::tempdir().unwrap();
        let json = |environment: &str, settings: &str| {
            format!(
                r#"{{
  "locals": {{ "base": {{ "tasks.max": 1, "kafka.topic": "${{var.topic}}" }} }},
  "resource": {{
    "confluent_connector": {{
      "a": [{{
        "environment": {environment},
        "config_sensitive": {{ "kafka.api.secret": "${{var.secret}}" }},
        "config_nonsensitive": {settings}
      }}]
    }}
  }}
}}"#
            )
        };
        let settings = r#"{
          "connector.class": "DatagenSource",
          "name": "a",
          "output.data.format": "AVRO",
          "quickstart": "ORDERS",
          "kafka.topic": "${var.topic}",
          "tasks.max": "x"
        }"#;
        let environment = r#"[{ "id": "${var.environment_id}" }]"#;
        let check = |content: String| {
            let path = write(&dir, "a.tf.json", &content);
            app.check_paths(&[path])
        };

        let results = check(json(environment, settings));
        let errors = &results.files[0].connectors[0].errors;
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].line, Some(14));
        let results = check(json(environment, &settings.replace("\"x\"", "2")));
        assert!(results.outcome(true).is_ok(), "{results:?}");
        assert!(results.files[0].connectors[0].warnings.is_empty());

        let errors = check(json("{}", &settings.replace("\"x\"", "2")));
        let errors = &errors.files[0].connectors[0].errors;
        assert!(errors[0].message.contains("environment"), "{errors:?}");

        let merged = r#""${merge(local.base, { \"connector.class\" = \"DatagenSource\" })}""#;
        let results = check(json(environment, merged));
        let connector = &results.files[0].connectors[0];
        assert_eq!(connector.class.as_deref(), Some("DatagenSource"));
        assert!(!connector.errors.iter().any(|e| e.message.contains("topic")));

        assert!(check("{".to_string()).outcome(false).is_err());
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
    async fn test_placeholders_are_reported_once_in_order_and_without_the_value() {
        let content = connector(
            "a",
            r#"{
    "connector.class"    = "S3Source"
    "name"               = "<REPLACE_WITH_NAME>"
    "input.data.format"  = "<REPLACE_WITH_INPUT_DATA_FORMAT>"
    "tasks.max"          = "1"
  }"#,
        )
        .replace(
            "= {}",
            r#"= { "kafka.api.secret" = "HUNTER2<REPLACE_WITH_X>" }"#,
        );
        let app = strict(Platform::Cloud).await;
        let config = &app.parse_terraform(&content).unwrap().connectors[0].config;
        let definition = ConnectorDefinition::get_connector_by_name("S3Source");
        let report = app.check_config(config, definition.as_ref(), false);
        assert_eq!(
            report.errors[..3],
            [
                "'input.data.format' still has a placeholder to replace",
                "'kafka.api.secret' still has a placeholder to replace",
                "'name' still has a placeholder to replace",
            ]
        );
        let text = format!("{report:?}");
        assert!(!text.contains("HUNTER2"));
        assert!(!text.contains("Invalid value"), "{text}");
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
}
