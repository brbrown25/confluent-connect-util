# Confluent Connect Utility

[![CI](https://github.com/brbrown25/confluent-connect-util/actions/workflows/ci.yml/badge.svg)](https://github.com/brbrown25/confluent-connect-util/actions/workflows/ci.yml)
[![Coverage](https://codecov.io/gh/brbrown25/confluent-connect-util/branch/main/graph/badge.svg)](https://codecov.io/gh/brbrown25/confluent-connect-util)
[![License](https://img.shields.io/badge/license-Apache%202.0-blue.svg)](LICENSE)
[![Release](https://img.shields.io/github/v/release/brbrown25/confluent-connect-util?include_prereleases)](https://github.com/brbrown25/confluent-connect-util/releases)

A command-line tool that validates and generates Kafka Connect connector configurations: Terraform for Confluent Cloud, and JSON for self-managed Connect workers. It works offline, from a built-in catalog of connector options.

## Features

- 🎯 **Interactive Connector Generation**: Guided prompts that write a starting configuration, with placeholders for you to fill in
- ✅ **Configuration Validation**: Validate existing connector configurations against connector definitions
- 🔍 **Plugin List**: List the connectors in the built-in catalog, by type and platform
- 📦 **230 Connector Classes**: About 120 for Confluent Cloud and 110 for self-managed Kafka Connect, kept in sync with the Confluent docs
- 🔀 **SMT Validation**: Checks Single Message Transforms and predicates
- 🎨 **Fuzzy Search**: Find a connector by typing part of its name
- 🔒 **Secret Checks**: Reports password options outside `config_sensitive`
- 📝 **Terraform Generation**: Generates Terraform configurations using HCL library for robust parsing and generation
- 🛠️ **Makefile Support**: Common development tasks via Makefile commands

## Installation

### With a Package Manager

These work from version 0.1.0:

```bash
# Windows, with Scoop
scoop install https://github.com/brbrown25/confluent-connect-util/releases/latest/download/connect-util.json

# Any platform with cargo-binstall; downloads a release instead of building
cargo binstall --git https://github.com/brbrown25/confluent-connect-util connect-util

# Container image, for amd64 and arm64
docker run --rm -v "$PWD:/work" ghcr.io/brbrown25/connect-util validate .
```

### From Releases

Set the version and your platform, then download from the
[Releases](https://github.com/brbrown25/confluent-connect-util/releases) page:

```bash
VERSION=v0.1.0
# Linux: x86_64-unknown-linux-musl or aarch64-unknown-linux-musl (static, work on any distribution)
# macOS: x86_64-apple-darwin (Intel) or aarch64-apple-darwin (Apple Silicon)
TARGET=x86_64-unknown-linux-musl

curl -fLO "https://github.com/brbrown25/confluent-connect-util/releases/download/${VERSION}/connect-util-${VERSION}-${TARGET}.tar.gz"
tar -xzf "connect-util-${VERSION}-${TARGET}.tar.gz"
sudo mv connect-util /usr/local/bin/
```

SHA-256 checksums are in `checksums.txt` on the same page. With the GitHub CLI, you can also check that a file
was built by this repository:

```bash
gh attestation verify "connect-util-${VERSION}-${TARGET}.tar.gz" --repo brbrown25/confluent-connect-util
```

On Windows, download the `.zip` for `x86_64-pc-windows-msvc` or `aarch64-pc-windows-msvc`, extract it, and
add the folder with `connect-util.exe` to your `PATH`.

### Shell Completions

`connect-util completions <shell>` prints a completion script for bash, zsh, fish, PowerShell or elvish:

```bash
connect-util completions zsh > "${fpath[1]}/_connect-util"
```

### From Source

#### Prerequisites

- [Rust](https://www.rust-lang.org/tools/install) 1.85 or later
- Cargo (comes with Rust)

#### Build

```bash
# Clone the repository
git clone https://github.com/brbrown25/confluent-connect-util.git
cd confluent-connect-util

# Build the release binary
cargo build --release

# The binary will be at target/release/connect-util (or connect-util.exe on Windows)
```

#### Install Locally

```bash
cargo install --path .
```

## Usage

### Basic Commands

#### List Available Plugins

List all available connector plugins:

```bash
connect-util list-plugins
```

Filter by connector type:

```bash
# List only source connectors
connect-util list-plugins --type source

# List only sink connectors
connect-util list-plugins --type sink
```

#### Generate Terraform Configuration

Generate a Terraform configuration interactively:

```bash
connect-util generate
```

The tool will guide you through:
1. Entering the connector name
2. Selecting the connector type (source or sink)
3. Choosing the connector (type to search)
4. Entering topics, for sinks
5. Choosing the input and output data formats, if the connector has them (Confluent Cloud only)

You can skip topics and formats. A skipped format uses the documented default if there is one.
Everything else that is left open becomes a placeholder.

The result is printed, or written to the file given with `--output`. Replace each `<REPLACE_WITH_...>`
placeholder, and add the credentials and other options your connector needs.

#### Generate Without Prompts

Name the connector with `--connector`, and nothing is asked. Use this in scripts:

```bash
connect-util generate \
  --name orders-sink \
  --connector PostgresSink \
  --topics orders,refunds \
  --input-format AVRO \
  --set connection.host=var.db_host \
  --set tasks.max=2 \
  --output orders-sink.tf
```

`--set` takes any documented option and rejects unknown names and invalid values. Values such as
`var.db_host` and `local.db_host` become Terraform references. Do not pass secrets this way: they end up in
your shell history and in the file.

Add `--standalone` to get a file that works by itself. It also has the provider requirement and a variable
for everything the connector refers to, and it takes secrets from sensitive variables instead of
placeholders.

An existing output file is only replaced with `--force`.

#### Validate Connector Configuration

Validate files, or every connector in a directory:

```bash
connect-util validate connector.tf
connect-util validate infrastructure/
cat connector.tf | connect-util validate -
```

Both `.tf` and `.tf.json` files work. In a directory, files without connectors are ignored, as are hidden
directories such as `.terraform`. Give `--skip-unrelated` to ignore single files without connectors too.

The validation checks:
- Connector configuration structure (required fields, sensitive fields)
- Terraform resource structure (environment and kafka_cluster blocks, and both configuration maps)
- Connector-specific configuration requirements
- Single Message Transforms (SMTs) and predicates

Files that cannot be read are always an error. Problems with a connector are printed, but the command still
exits with 0. Add `--strict` to exit with an error instead, for example in CI:

```bash
connect-util validate connector.tf --strict
```

For other tools, use `--format json` or `--format sarif`. Both include line numbers. GitHub and other code
scanning services show SARIF results on pull requests.

Terraform references such as `var.topic` count as set, but their values cannot be checked. Lists
written as `join(",", ["topic1", "topic2"])` are read and checked.

Settings can be spread over `merge(...)` and `locals` in the same file. If part of them is only known to
Terraform, the rest is checked and a warning says so. A connector that cannot be read at all, for example
because `connector.class` is a variable, is listed as not checked, and `--strict` then fails.

Options that the connector does not document give a warning, with a suggestion if it looks like a typo.
So do secrets written into the file instead of referenced with a variable or a config provider.
Numbers and booleans have to fit the documented type, and `<REPLACE_WITH_...>` placeholders have to be
replaced.

Confluent Cloud custom connectors (`confluent.connector.type = "CUSTOM"`) are accepted. The tool does not
know their own options, so only their secrets and transforms are checked.

SMT checks cover missing or misspelled types, missing `$Key`/`$Value` suffixes, required properties,
invalid values, duplicate aliases and undefined predicates. On Confluent Cloud they also cover the limit of
10 transforms, reserved aliases and unsupported transforms such as `RegexRouter`. Custom transform
classes only give a warning.

#### GitHub Actions

This checks every connector in the repository, and shows problems on the changed lines of a pull request:

```yaml
permissions:
  contents: read
  security-events: write # Only for upload-sarif

steps:
  - uses: actions/checkout@v7
  - uses: brbrown25/confluent-connect-util@v0.1.0
    with:
      paths: infrastructure
      sarif-file: connectors.sarif
  - uses: github/codeql-action/upload-sarif@v4
    if: always()
    with:
      sarif_file: connectors.sarif
```

Set `platform: oss` for self-managed connectors, and `strict: false` to only report problems.

#### pre-commit

```yaml
repos:
  - repo: https://github.com/brbrown25/confluent-connect-util
    rev: v0.1.0
    hooks:
      - id: connect-util # or connect-util-oss for self-managed connectors
```

#### Self-Managed Kafka Connect

Every command targets Confluent Cloud by default. Add `--platform oss` for connectors that run on your
own Connect workers. These use Java class names, different option names, and the JSON format of the
Connect REST API instead of Terraform:

```bash
connect-util list-plugins --platform oss
connect-util generate --platform oss --name my-sink --output my-sink.json
connect-util validate --platform oss my-sink.json
```

Connectors that are not in the catalog give a warning, and their framework settings and SMTs are still
checked. Many of the self-managed connectors in the catalog need a Confluent license.

## Command Reference

These options work with every command:

- `-p, --platform <PLATFORM>`: `cloud` (default) or `oss`
- `--strict`: With `validate`, exit with an error if any configuration is invalid

### `generate`

Generate Terraform configuration for a connector.

**Options:**
- `-n, --name <NAME>`: Connector name (optional - will prompt if not provided)
- `-o, --output <OUTPUT>`: Output file path (optional - prints to the terminal if not provided)
- `--force`: Replace the output file if it exists
- `--connector <CLASS>`: Connector class, as shown by `list-plugins`. Needs `--name`; nothing is asked
- `--topics <TOPICS>`: Topics for a sink, separated by commas
- `--input-format <FORMAT>`, `--output-format <FORMAT>`: Data formats
- `--set <NAME=VALUE>`: Set an option. Can be repeated
- `--standalone`: Also write the provider requirement and variables, and use variables for secrets

**Example:**
```bash
connect-util generate --name my-connector --output my-connector.tf
```

### `validate`

Validate connector configurations.

**Options:**
- `<PATH>...`: Files or directories, or `-` for standard input
- `-c, --config-file <CONFIG_FILE>`: The same as giving the file as `<PATH>`
- `-f, --format <FORMAT>`: `text` (default), `json` or `sarif`
- `--skip-unrelated`: Ignore files without connectors

**Example:**
```bash
connect-util validate connector.tf
```

### `list-plugins`

List available connector plugins.

**Options:**
- `-t, --type <TYPE>`: Filter by connector type (source, sink) (optional)

**Example:**
```bash
connect-util list-plugins --type source
```

## Generated Terraform Structure

The tool generates Terraform configurations using direct `confluent_connector` resources:

```terraform
resource "confluent_connector" "my_connector" {
  status = var.status

  environment {
    id = var.environment_id
  }

  kafka_cluster {
    id = var.kafka_cluster.id
  }

  config_sensitive = {
    "aws.access.key.id" = "<REPLACE_WITH_ACTUAL_VALUE>"
    "aws.secret.access.key" = "<REPLACE_WITH_ACTUAL_VALUE>"
  }
  config_nonsensitive = {
    "connector.class" = "S3_SINK"
    name = "my-connector"
    "kafka.auth.mode" = "SERVICE_ACCOUNT"
    "kafka.service.account.id" = var.service_account_id
    topics = join(",", ["orders", "users"])
    "s3.bucket.name" = "<REPLACE_WITH_BUCKET_NAME>"
    "input.data.format" = "AVRO"
    "output.data.format" = "AVRO"
    "tasks.max" = "1"
    # ... other connector-specific configuration
  }

  lifecycle {
    ignore_changes = [
      config_nonsensitive["kafka.deployment.type"],
      # ... other attributes that Confluent Cloud manages
    ]
  }
}
```

Declare the `status`, `environment_id`, `kafka_cluster` and `service_account_id` variables yourself, or use
`--standalone`.

## Supported Connectors

The tool supports about 120 Confluent Cloud connector classes, including:

### Source Connectors
- **PostgresCdcSourceV2**: PostgreSQL Change Data Capture
- **MySqlCdcSourceV2**: MySQL Change Data Capture
- **PostgresSource**: PostgreSQL (JDBC)
- **HttpSourceV2**: HTTP API polling
- **S3Source**: Amazon S3 source
- **PubSubSource**: Google Cloud Pub/Sub
- **AzureEventHubsSource**: Azure Event Hubs
- **GithubSource**: GitHub integration
- **DatagenSource**: Data generation for testing
- And many more...

### Sink Connectors
- **S3_SINK**: Amazon S3 storage
- **PostgresSink**: PostgreSQL sink
- **MySqlSink**: MySQL sink
- **ElasticsearchSinkV2**: Elasticsearch indexing
- **MongoDbAtlasSink**: MongoDB storage
- **BigQueryStorageSink**: Google BigQuery
- **SnowflakeSink**: Snowflake data warehouse
- **ClickHouseSink**: ClickHouse analytics database
- **SplunkSink**: Splunk logging platform
- And many more...

Run `connect-util list-plugins` to see the complete list, or `connect-util list-plugins --platform oss` for self-managed connectors.

## Development

### Prerequisites

- Rust 1.85 or later
- Cargo
- Make (optional, for using Makefile commands)

### Setup

```bash
# Clone the repository
git clone https://github.com/brbrown25/confluent-connect-util.git
cd confluent-connect-util

# Install dependencies
cargo build
# or use Makefile
make build
```

### Using the Makefile

The project includes a Makefile with common development commands:

```bash
# Show all available commands
make help

# Build the project (debug)
make build
# or
make debug

# Build release
make release

# Run all tests
make test

# Run tests with verbose output
make test-verbose

# Run tests in watch mode (requires cargo-watch)
make test-watch

# Format code
make fmt

# Check formatting without changes
make fmt-check

# Run linter
make lint

# Auto-fix linting issues
make lint-fix

# Generate coverage report (requires cargo-tarpaulin)
make coverage

# Generate HTML coverage report
make coverage-html

# Check formatting and linting
make check

# Run all checks (format, lint, test)
make all

# Run CI checks
make ci

# Clean build artifacts
make clean

# Install development tools
make install-tools
```

### Updating the Connector Catalog

Connector options live in `src/connectors/catalog/cloud.json` and `oss.json`. Do not edit these files.
They are generated from the public Confluent docs:

```bash
make sync-catalog
```

The docs do not mark required options, so the sync infers them: high importance, no default, and set in
every complete example. Put corrections in `src/connectors/catalog/overrides.json`, which the sync
applies on top. The sync writes nothing if a connector has disappeared, unless you pass `--allow-removals`.

The `Sync connector catalog` workflow does this weekly and opens a pull request. It needs
**Settings > Actions > General > Allow GitHub Actions to create and approve pull requests**.

### Running Tests

```bash
# Using Makefile (recommended)
make test

# Or using cargo directly
cargo test

# Run tests with output
cargo test -- --nocapture
# or
make test-verbose

# Run tests for a specific module
cargo test --lib
```

### Code Coverage

```bash
# Using Makefile
make coverage        # XML report
make coverage-html    # HTML report

# Or using cargo-tarpaulin directly
cargo install cargo-tarpaulin
cargo tarpaulin --out Html --output-dir coverage
```

### Linting

```bash
# Using Makefile (recommended)
make lint        # Check for issues
make lint-fix    # Auto-fix issues

# Or using cargo directly
cargo fmt --check
cargo fmt
cargo clippy --all-targets --all-features -- -D warnings
```

### Building

```bash
# Using Makefile
make build       # Debug build
make release     # Release build

# Or using cargo directly
cargo build
cargo build --release
```

## CI/CD

This project uses GitHub Actions for continuous integration and deployment:

- **CI Workflow**: Runs on every push and pull request
  - Linting (rustfmt, clippy)
  - Testing across multiple platforms
  - Code coverage reporting

- **Release Please Workflow**: Keeps a release pull request open
- **Release Workflow**: Builds binaries for Linux, macOS and Windows, and attaches them to the release

### Release Process

[release-please](https://github.com/googleapis/release-please) reads the commits on `main` and keeps a pull
request open with the next version and the changelog. Merge that pull request to release. The workflow then
creates the tag and the GitHub release, and adds the binaries, checksums and provenance attestations.

The version follows from the commit messages, which use
[Conventional Commits](https://www.conventionalcommits.org/). Until 1.0, `feat:` and breaking changes
(`feat!:`) raise the minor version, and `fix:` raises the patch version.

It needs **Settings > Actions > General > Allow GitHub Actions to create and approve pull requests**.

Each release also gets a Scoop manifest, a Homebrew formula and a container image. Two more steps are off
until they are set up:

- **Homebrew:** Create a tap repository, such as `brbrown25/homebrew-tap`. Set the repository variable
  `HOMEBREW_TAP` to its name, and the secret `HOMEBREW_TAP_TOKEN` to a token that can write to it.
- **crates.io:** Publish the first version by hand with `cargo publish`. Add `release-please.yml` of this
  repository as a trusted publisher on crates.io, then set the repository variable `PUBLISH_CRATE` to `true`.

To try a build before a release, push an alpha tag. This creates a pre-release:

```bash
git tag v0.1.0-alpha.3
git push origin v0.1.0-alpha.3
```

## Contributing

Contributions are welcome! Please follow these steps:

1. Fork the repository
2. Create a feature branch (`git checkout -b feature/amazing-feature`)
3. Make your changes
4. Run tests and linting (`cargo test && cargo clippy`)
5. Commit your changes with a [Conventional Commits](https://www.conventionalcommits.org/) message (`git commit -m 'feat: add some amazing feature'`)
6. Push to the branch (`git push origin feature/amazing-feature`)
7. Open a Pull Request

### Development Guidelines

- Follow Rust conventions and best practices
- Write tests for new features
- Update documentation as needed
- Ensure all tests pass and linting checks succeed
- Keep commits focused and well-described

## Terraform Resource Structure

The generated Terraform uses direct `confluent_connector` resources with:

- **Status**: Variable reference (`var.status`)
- **Environment**: Block with `id` attribute (`var.environment_id`)
- **Kafka Cluster**: Block with `id` attribute (`var.kafka_cluster.id`)
- **Config Maps**: Separate `config_sensitive` and `config_nonsensitive` maps
- **Lifecycle**: Automatic ignore_changes for auto-managed Confluent Cloud attributes
- **Topics**: `join(",", [...])` with the topics you enter for a sink, or a placeholder
- **Data Formats**: The formats you choose, the documented default, or a placeholder

## Security Considerations

- No API keys or credentials are stored by the tool
- All sensitive values are marked as placeholders in generated Terraform
- Proper error handling for validation failures
- Support for service account-based authentication patterns

## Troubleshooting

Set `RUST_LOG=info` to print logs to stderr.

### Common Issues

**Issue**: "Command not found: connect-util"
- **Solution**: Ensure the binary is in your PATH or use the full path to the binary

**Issue**: "Failed to parse Terraform file"
- **Solution**: Ensure the Terraform file is valid and follows the expected structure

**Issue**: "Connector plugin not found"
- **Solution**: Verify the connector name is correct using `connect-util list-plugins`

## License

This project is licensed under the terms specified in the [LICENSE](LICENSE) file.

## Support

For issues, questions, or contributions, please open an issue on the [GitHub repository](https://github.com/brbrown25/confluent-connect-util/issues).

## Acknowledgments

- Built with [Rust](https://www.rust-lang.org/)
- Uses [clap](https://github.com/clap-rs/clap) for CLI parsing
- Uses [dialoguer](https://github.com/console-rs/dialoguer) for interactive prompts
- Uses [hcl-rs](https://github.com/martinohmann/hcl-rs) for HCL parsing and generation
- Connector options come from the [Confluent documentation](https://docs.confluent.io/)
