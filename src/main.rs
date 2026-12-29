use clap::{Parser, Subcommand};
use connect_util::{
    app::ConnectUtilApp,
    error::ConnectUtilError,
    types::{ConnectorOptions, Platform},
};
use std::process::ExitCode;
use tracing::{info, level_filters::LevelFilter};

#[derive(Parser)]
#[command(name = "connect-util")]
#[command(about = "Interactive Kafka Connect Connector Terraform Generator")]
#[command(version = "0.1.0")]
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
    /// Generate Terraform configuration interactively
    Generate {
        /// Connector name (optional - will prompt if not provided)
        #[arg(short, long)]
        name: Option<String>,

        /// Output file path (optional - will prompt if not provided)
        #[arg(short, long)]
        output: Option<String>,

        /// Overwrite the output file if it already exists
        #[arg(long)]
        force: bool,
    },

    /// Validate a connector configuration
    Validate {
        /// Connector configuration file
        #[arg(short, long)]
        config_file: String,
    },

    /// List available connector plugins
    ListPlugins {
        /// Filter by connector type (source, sink)
        #[arg(short, long, value_parser = ["source", "sink"])]
        r#type: Option<String>,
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
            eprintln!("Error: {error}");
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
        } => {
            info!("Starting interactive Terraform generation");
            let options = ConnectorOptions {
                name,
                output,
                force,
            };
            app.generate_terraform_interactive(options).await?;
        }

        Commands::Validate { config_file } => {
            info!("Validating connector configuration");
            app.validate_connector(&config_file).await?;
        }

        Commands::ListPlugins { r#type } => {
            info!("Listing available connector plugins");
            app.list_plugins(r#type).await?;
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
    use clap::CommandFactory;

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
    fn test_cli_parsing_validate_command() {
        let cli = Cli::try_parse_from([
            "connect-util",
            "validate",
            "--config-file",
            "test-config.tf",
        ])
        .unwrap();

        match cli.command {
            Commands::Validate { config_file } => {
                assert_eq!(config_file, "test-config.tf");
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
            Commands::Validate { config_file } => {
                assert_eq!(config_file, "test-config.tf");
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

        assert!(version.contains("0.1.0"));
    }

    #[test]
    fn test_cli_parsing_generate_force_flag() {
        let result = Cli::try_parse_from([
            "connect-util",
            "generate",
            "--name",
            "my-connector",
            "--output",
            "my-connector.tf",
            "--force",
        ]);
        assert!(result.is_ok(), "{:?}", result.err());
    }
}
