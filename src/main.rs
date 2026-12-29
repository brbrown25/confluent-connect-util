use clap::{CommandFactory, Parser, Subcommand};
use connect_util::{
    app::ConnectUtilApp,
    error::ConnectUtilError,
    report::Format,
    types::{ConnectorOptions, DataFormat, Platform},
    validation::printable,
};
use std::process::ExitCode;
use tracing::{info, level_filters::LevelFilter};

#[derive(Parser)]
#[command(name = "connect-util")]
#[command(about = "Interactive Kafka Connect Connector Terraform Generator")]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Commands,

    /// Where the connector runs
    #[arg(short, long, global = true, value_enum, default_value_t)]
    platform: Platform,

    /// With `validate`: exit with an error if any configuration is invalid
    #[arg(long, global = true)]
    strict: bool,
}

#[derive(Subcommand)]
enum Commands {
    /// Generate Terraform configuration interactively, or from options
    Generate {
        /// Connector name (optional - will prompt if not provided)
        #[arg(short, long)]
        name: Option<String>,

        /// Output file path (optional - prints to stdout if not provided)
        #[arg(short, long)]
        output: Option<String>,

        /// Replace the output file if it exists
        #[arg(long, requires = "output")]
        force: bool,

        /// Connector class, as shown by `list-plugins`. Nothing is asked if this is given
        #[arg(long, value_name = "CLASS", requires = "name")]
        connector: Option<String>,

        /// Topics for a sink, separated by commas
        #[arg(long, value_delimiter = ',')]
        topics: Vec<String>,

        /// Input data format
        #[arg(long, value_enum, value_name = "FORMAT", ignore_case = true)]
        input_format: Option<DataFormat>,

        /// Output data format
        #[arg(long, value_enum, value_name = "FORMAT", ignore_case = true)]
        output_format: Option<DataFormat>,

        /// Set an option. A value like `var.name` or `local.name` becomes a Terraform reference
        #[arg(long = "set", value_name = "NAME=VALUE", value_parser = parse_setting)]
        settings: Vec<(String, String)>,

        /// Also write the provider requirement and variables, and use variables for secrets
        #[arg(long)]
        standalone: bool,
    },

    /// Validate a connector configuration
    Validate {
        /// Files or directories to check, or `-` for standard input
        #[arg(value_name = "PATH", required_unless_present = "config_file")]
        paths: Vec<String>,

        /// Connector configuration file. The same as giving it as PATH
        #[arg(short, long)]
        config_file: Vec<String>,

        /// How to print the results
        #[arg(short, long, value_enum, default_value_t)]
        format: Format,

        /// Leave out files without connectors instead of treating them as an error
        #[arg(long)]
        skip_unrelated: bool,
    },

    /// List available connector plugins
    ListPlugins {
        /// Filter by connector type (source, sink)
        #[arg(short, long, value_parser = ["source", "sink"])]
        r#type: Option<String>,
    },

    /// Show the options of a connector, with their types, defaults and valid values
    Describe {
        /// Connector class, as shown by `list-plugins`
        #[arg(value_name = "CLASS")]
        class: String,
    },

    /// Print a completion script for a shell
    Completions {
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },

    /// Refresh the built-in connector catalog from the Confluent documentation
    #[cfg(feature = "sync")]
    Sync {
        /// Directory that holds the catalog files
        #[arg(long, default_value = "src/connectors/catalog")]
        catalog_dir: std::path::PathBuf,

        /// Write the catalog even if connectors have disappeared from the documentation
        #[arg(long)]
        allow_removals: bool,
    },
}

/// Splits `name=value` at the first `=`
fn parse_setting(text: &str) -> Result<(String, String), String> {
    match text.split_once('=') {
        Some((name, value)) if !name.trim().is_empty() => {
            Ok((name.trim().to_string(), value.to_string()))
        }
        _ => Err("expected NAME=VALUE".to_string()),
    }
}

#[cfg(not(tarpaulin_include))]
#[tokio::main]
async fn main() -> ExitCode {
    // Logs are off unless RUST_LOG asks for them, and never mix with output on stdout.
    let level = std::env::var("RUST_LOG")
        .ok()
        .and_then(|level| level.parse().ok())
        .unwrap_or(LevelFilter::OFF);
    tracing_subscriber::fmt()
        .with_max_level(level)
        .with_writer(std::io::stderr)
        .init();

    match run(Cli::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // Errors can quote the configuration file. Some have several lines.
            let lines: Vec<String> = error.to_string().lines().map(printable).collect();
            eprintln!("Error: {}", lines.join("\n"));
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(tarpaulin_include))]
async fn run(cli: Cli) -> Result<(), ConnectUtilError> {
    let mut app = ConnectUtilApp::new()
        .await?
        .with_platform(cli.platform)
        .with_strict(cli.strict);

    match cli.command {
        Commands::Generate {
            name,
            output,
            force,
            connector,
            topics,
            input_format,
            output_format,
            settings,
            standalone,
        } => {
            info!("Generating a configuration");
            app.generate(ConnectorOptions {
                name,
                output,
                force,
                connector,
                topics,
                input_format,
                output_format,
                settings,
                standalone,
            })
            .await?;
        }

        Commands::Validate {
            mut paths,
            config_file,
            format,
            skip_unrelated,
        } => {
            info!("Validating connector configuration");
            paths.extend(config_file);
            app.with_skip_unrelated(skip_unrelated)
                .validate_paths(&paths, format)
                .await?;
        }

        Commands::ListPlugins { r#type } => {
            info!("Listing available connector plugins");
            app.list_plugins(r#type).await?;
        }

        Commands::Describe { class } => {
            info!("Describing a connector");
            app.describe(&class).await?;
        }

        Commands::Completions { shell } => {
            let mut command = Cli::command();
            clap_complete::generate(shell, &mut command, "connect-util", &mut std::io::stdout());
        }

        #[cfg(feature = "sync")]
        Commands::Sync {
            catalog_dir,
            allow_removals,
        } => {
            connect_util::sync::sync(&catalog_dir, allow_removals)?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cli_parsing_generate_command() {
        let cli = Cli::try_parse_from([
            "connect-util",
            "generate",
            "--name",
            "test-connector",
            "--output",
            "test-output.tf",
        ])
        .unwrap();

        match cli.command {
            Commands::Generate { name, output, .. } => {
                assert_eq!(name, Some("test-connector".to_string()));
                assert_eq!(output, Some("test-output.tf".to_string()));
            }
            _ => panic!("Expected Generate command"),
        }
    }

    #[test]
    fn test_cli_parsing_generate_command_minimal() {
        let cli = Cli::try_parse_from(["connect-util", "generate"]).unwrap();

        match cli.command {
            Commands::Generate { name, output, .. } => {
                assert_eq!(name, None);
                assert_eq!(output, None);
            }
            _ => panic!("Expected Generate command"),
        }
    }

    #[test]
    fn test_cli_generate_without_prompts() {
        let cli = Cli::try_parse_from([
            "connect-util",
            "generate",
            "--name=a",
            "--connector=S3_SINK",
            "--topics=a,b",
            "--input-format=avro",
            "--output-format=JSON_SR",
            "--set=path.format='d'=YYYY",
            "--set",
            "tasks.max=2",
        ])
        .unwrap();
        let Commands::Generate {
            topics,
            input_format,
            output_format,
            settings,
            ..
        } = cli.command
        else {
            panic!("Expected Generate command")
        };
        assert_eq!(topics, ["a", "b"]);
        assert_eq!(input_format, Some(DataFormat::Avro));
        assert_eq!(output_format, Some(DataFormat::JsonSr));
        assert_eq!(
            settings[0],
            ("path.format".to_string(), "'d'=YYYY".to_string())
        );
        assert_eq!(settings.len(), 2);

        for bad in [
            vec!["--connector=S3_SINK"],
            vec!["--name=a", "--force"],
            vec!["--name=a", "--set=x"],
            vec!["--name=a", "--input-format=xml"],
        ] {
            let args = ["connect-util", "generate"].into_iter().chain(bad.clone());
            assert!(Cli::try_parse_from(args).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn test_cli_parsing_validate_command() {
        let cli = Cli::try_parse_from([
            "connect-util",
            "validate",
            "--config-file",
            "test-config.tf",
        ])
        .unwrap();

        match cli.command {
            Commands::Validate { config_file, .. } => {
                assert_eq!(config_file, ["test-config.tf"]);
            }
            _ => panic!("Expected Validate command"),
        }
    }

    #[test]
    fn test_cli_parsing_list_plugins_command() {
        let cli =
            Cli::try_parse_from(["connect-util", "list-plugins", "--type", "source"]).unwrap();

        match cli.command {
            Commands::ListPlugins { r#type } => {
                assert_eq!(r#type, Some("source".to_string()));
            }
            _ => panic!("Expected ListPlugins command"),
        }
    }

    #[test]
    fn test_cli_parsing_describe_command() {
        let cli = Cli::try_parse_from(["connect-util", "describe", "PostgresSink"]).unwrap();
        assert!(matches!(cli.command, Commands::Describe { class } if class == "PostgresSink"));
        assert!(Cli::try_parse_from(["connect-util", "describe"]).is_err());
    }

    #[test]
    fn test_cli_list_plugins_rejects_invalid_type() {
        let result = Cli::try_parse_from(["connect-util", "list-plugins", "--type", "bogus"]);
        assert!(result.is_err());
    }

    #[test]
    fn test_cli_parsing_list_plugins_command_minimal() {
        let cli = Cli::try_parse_from(["connect-util", "list-plugins"]).unwrap();

        match cli.command {
            Commands::ListPlugins { r#type } => {
                assert_eq!(r#type, None);
            }
            _ => panic!("Expected ListPlugins command"),
        }
    }

    #[test]
    fn test_cli_help_generation() {
        let mut cli = Cli::command();
        let help = cli.render_help().to_string();

        assert!(help.contains("Interactive Kafka Connect Connector Terraform Generator"));
        assert!(help.contains("generate"));
        assert!(help.contains("validate"));
        assert!(help.contains("list-plugins"));
        assert!(help.contains("Usage: connect-util"));
    }

    #[test]
    fn test_cli_generate_help() {
        let mut cli = Cli::command();
        let help = cli.render_help().to_string();

        assert!(help.contains("Generate Terraform configuration interactively"));
        assert!(help.contains("generate"));
    }

    #[test]
    fn test_cli_validate_help() {
        let mut cli = Cli::command();
        let help = cli.render_help().to_string();

        assert!(help.contains("Validate a connector configuration"));
        assert!(help.contains("validate"));
    }

    #[test]
    fn test_cli_list_plugins_help() {
        let mut cli = Cli::command();
        let help = cli.render_help().to_string();

        assert!(help.contains("List available connector plugins"));
        assert!(help.contains("list-plugins"));
    }

    #[test]
    fn test_cli_invalid_command() {
        let result = Cli::try_parse_from(["connect-util", "invalid-command"]);

        assert!(result.is_err());
    }

    #[test]
    fn test_cli_missing_required_arg() {
        let result = Cli::try_parse_from(["connect-util", "validate"]);

        assert!(result.is_err());
    }

    #[test]
    fn test_cli_short_args() {
        let cli = Cli::try_parse_from([
            "connect-util",
            "generate",
            "-n",
            "test-connector",
            "-o",
            "test.tf",
        ])
        .unwrap();

        match cli.command {
            Commands::Generate { name, output, .. } => {
                assert_eq!(name, Some("test-connector".to_string()));
                assert_eq!(output, Some("test.tf".to_string()));
            }
            _ => panic!("Expected Generate command"),
        }
    }

    #[test]
    fn test_cli_validate_short_args() {
        let cli =
            Cli::try_parse_from(["connect-util", "validate", "-c", "test-config.tf"]).unwrap();

        match cli.command {
            Commands::Validate { config_file, .. } => {
                assert_eq!(config_file, ["test-config.tf"]);
            }
            _ => panic!("Expected Validate command"),
        }
    }

    #[test]
    fn test_cli_list_plugins_short_args() {
        let cli = Cli::try_parse_from(["connect-util", "list-plugins", "-t", "sink"]).unwrap();

        match cli.command {
            Commands::ListPlugins { r#type } => {
                assert_eq!(r#type, Some("sink".to_string()));
            }
            _ => panic!("Expected ListPlugins command"),
        }
    }

    #[test]
    fn test_cli_version() {
        let cli = Cli::command();
        let version = cli.render_version().to_string();

        assert!(version.contains(env!("CARGO_PKG_VERSION")));
    }
}
