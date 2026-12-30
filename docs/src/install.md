# Installation

## With a Package Manager

```bash
# macOS and Linux, with Homebrew
brew install brbrown25/tap/connect-util

# Windows, with Scoop
scoop install https://github.com/brbrown25/confluent-connect-util/releases/latest/download/connect-util.json

# Any platform, with Rust 1.85 or later; builds from crates.io
cargo install --locked connect-util

# Any platform with cargo-binstall; downloads a release instead of building
cargo binstall connect-util

# Container image, for amd64 and arm64
docker run --rm -v "$PWD:/work" ghcr.io/brbrown25/connect-util validate .
```

## From Releases

Set the version and your platform, then download from the
[Releases](https://github.com/brbrown25/confluent-connect-util/releases) page:

<!-- x-release-please-start-version -->
```bash
VERSION=v0.1.1
# Linux: x86_64-unknown-linux-musl or aarch64-unknown-linux-musl (static, work on any distribution)
# macOS: x86_64-apple-darwin (Intel) or aarch64-apple-darwin (Apple Silicon)
TARGET=x86_64-unknown-linux-musl

curl -fLO "https://github.com/brbrown25/confluent-connect-util/releases/download/${VERSION}/connect-util-${VERSION}-${TARGET}.tar.gz"
tar -xzf "connect-util-${VERSION}-${TARGET}.tar.gz"
sudo mv connect-util /usr/local/bin/
```
<!-- x-release-please-end-version -->

SHA-256 checksums are in `checksums.txt` on the same page. With the GitHub CLI, you can also check that a file
was built by this repository:

```bash
gh attestation verify "connect-util-${VERSION}-${TARGET}.tar.gz" --repo brbrown25/confluent-connect-util
```

On Windows, download the `.zip` for `x86_64-pc-windows-msvc` or `aarch64-pc-windows-msvc`, extract it, and
add the folder with `connect-util.exe` to your `PATH`.

## Shell Completions

Homebrew sets these up for bash, zsh and fish. Otherwise, `connect-util completions <shell>` prints a
completion script for bash, zsh, fish, PowerShell or elvish:

```bash
connect-util completions zsh > "${fpath[1]}/_connect-util"
```

## From Source

### Prerequisites

- [Rust](https://www.rust-lang.org/tools/install) 1.85 or later
- Cargo (comes with Rust)

### Build

```bash
# Clone the repository
git clone https://github.com/brbrown25/confluent-connect-util.git
cd confluent-connect-util

# Build the release binary
cargo build --release

# The binary will be at target/release/connect-util (or connect-util.exe on Windows)
```

### Install Locally

```bash
cargo install --path .
```
