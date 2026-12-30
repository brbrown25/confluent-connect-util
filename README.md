# Confluent Connect Utility

[![CI](https://github.com/brbrown25/confluent-connect-util/actions/workflows/ci.yml/badge.svg)](https://github.com/brbrown25/confluent-connect-util/actions/workflows/ci.yml)
[![Coverage](https://codecov.io/gh/brbrown25/confluent-connect-util/branch/main/graph/badge.svg)](https://codecov.io/gh/brbrown25/confluent-connect-util)
[![License](https://img.shields.io/badge/license-Apache%202.0-blue.svg)](LICENSE)
[![Release](https://img.shields.io/github/v/release/brbrown25/confluent-connect-util?include_prereleases)](https://github.com/brbrown25/confluent-connect-util/releases)

connect-util checks and writes Kafka Connect connector configurations: Terraform for Confluent Cloud, and JSON
for self-managed Connect workers. It works offline, from a built-in catalog of about 230 connectors, so it
can check a pull request without a running cluster or credentials.

**[Documentation](https://brbrown25.github.io/confluent-connect-util/)**

- **Validate:** missing options, typos, wrong values and types, misplaced or hard-coded secrets, and
  transforms (SMTs)
- **Generate:** a starting configuration for any connector in the catalog, with or without prompts
- **CI:** a GitHub Action, pre-commit hooks, and JSON and SARIF output

## Installation

```bash
# macOS and Linux, with Homebrew
brew install brbrown25/tap/connect-util

# Windows, with Scoop
scoop install https://github.com/brbrown25/confluent-connect-util/releases/latest/download/connect-util.json

# Any platform, with Rust 1.85 or later
cargo install --locked connect-util

# Any platform with cargo-binstall; downloads a release instead of building
cargo binstall connect-util

# Container image
docker run --rm -v "$PWD:/work" ghcr.io/brbrown25/connect-util validate .
```

Or download a binary from the [releases](https://github.com/brbrown25/confluent-connect-util/releases).

See [Installation](https://brbrown25.github.io/confluent-connect-util/install.html) for checksums, provenance and shell completions.

## Usage

```bash
# Check every connector in a directory, and fail if there are problems
connect-util validate infrastructure --strict

# Write a new configuration, with prompts
connect-util generate --output my-connector.tf

# Or without
connect-util generate --name orders-sink --connector PostgresSink --topics orders

# List the connectors in the catalog
connect-util list-plugins --type sink

# Show the options of one connector
connect-util describe PostgresSink
```

Add `--platform oss` for self-managed connectors.

In GitHub Actions:

<!-- x-release-please-start-version -->
```yaml
- uses: brbrown25/confluent-connect-util@v0.1.2
  with:
    paths: infrastructure
```
<!-- x-release-please-end-version -->

The documentation has more about [validating](https://brbrown25.github.io/confluent-connect-util/validate.html), [generating](https://brbrown25.github.io/confluent-connect-util/generate.html),
[CI](https://brbrown25.github.io/confluent-connect-util/ci.html), and [every connector and its options](https://brbrown25.github.io/confluent-connect-util/connectors/index.html).

## Contributing

Contributions are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md) to get started.

Report vulnerabilities privately, as described in [SECURITY.md](SECURITY.md).

## License

[Apache License 2.0](LICENSE)
