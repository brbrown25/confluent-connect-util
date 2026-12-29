# Development

## Prerequisites

- Rust 1.85 or later
- Cargo
- Make (optional, for using Makefile commands)

## Setup

```bash
# Clone the repository
git clone https://github.com/brbrown25/confluent-connect-util.git
cd confluent-connect-util

# Install dependencies
cargo build
# or use Makefile
make build
```

## Using the Makefile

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

## Updating the Connector Catalog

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

## Running Tests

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

## Code Coverage

```bash
# Using Makefile
make coverage        # XML report
make coverage-html    # HTML report

# Or using cargo-tarpaulin directly
cargo install cargo-tarpaulin
cargo tarpaulin --out Html --output-dir coverage
```

## Linting

```bash
# Using Makefile (recommended)
make lint        # Check for issues
make lint-fix    # Auto-fix issues

# Or using cargo directly
cargo fmt --check
cargo fmt
cargo clippy --all-targets --all-features -- -D warnings
```

## Building

```bash
# Using Makefile
make build       # Debug build
make release     # Release build

# Or using cargo directly
cargo build
cargo build --release
```

## CI

This project uses GitHub Actions for continuous integration and deployment:

- **CI Workflow**: Runs on every push and pull request
  - Linting (rustfmt, clippy)
  - Testing across multiple platforms
  - Code coverage reporting

- **Release Please Workflow**: Keeps a release pull request open
- **Release Workflow**: Builds binaries for Linux, macOS and Windows, and attaches them to the release

## This Site

The pages are in `docs/src`. The command and connector references are generated from the tool, so do not
edit those. To build the site, install [mdBook](https://rust-lang.github.io/mdBook/) and run:

```bash
cargo build
scripts/build-docs.py target/debug/connect-util
```

The result is in `target/docs/book`.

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
