#!/usr/bin/env bash
# Writes the Homebrew formula and the Scoop manifest for a release.
# Usage: scripts/package-manifests.sh <tag> <checksums.txt> <output directory>
set -euo pipefail

tag=$1 checksums=$2 out=$3
version=${tag#v}
base="https://github.com/brbrown25/confluent-connect-util/releases/download/$tag"
description="Validate and generate Kafka Connect connector configurations"
homepage="https://github.com/brbrown25/confluent-connect-util"

file() { echo "connect-util-$tag-$1"; }
sha() {
  local sum
  sum=$(awk -v f="$(file "$1")" '$2 == f { print $1 }' "$checksums")
  [[ "$sum" =~ ^[0-9a-f]{64}$ ]] || { echo "No checksum for $(file "$1")" >&2; exit 1; }
  echo "$sum"
}
# Assigned first, because a failure inside a here-document would not stop the script.
mac_arm=$(sha aarch64-apple-darwin.tar.gz)
mac_intel=$(sha x86_64-apple-darwin.tar.gz)
linux_arm=$(sha aarch64-unknown-linux-musl.tar.gz)
linux_intel=$(sha x86_64-unknown-linux-musl.tar.gz)
windows_arm=$(sha aarch64-pc-windows-msvc.zip)
windows_intel=$(sha x86_64-pc-windows-msvc.zip)

mkdir -p "$out"
cat > "$out/connect-util.rb" <<RUBY
class ConnectUtil < Formula
  desc "$description"
  homepage "$homepage"
  version "$version"
  license "Apache-2.0"

  on_macos do
    on_arm do
      url "$base/$(file aarch64-apple-darwin.tar.gz)"
      sha256 "$mac_arm"
    end
    on_intel do
      url "$base/$(file x86_64-apple-darwin.tar.gz)"
      sha256 "$mac_intel"
    end
  end

  on_linux do
    on_arm do
      url "$base/$(file aarch64-unknown-linux-musl.tar.gz)"
      sha256 "$linux_arm"
    end
    on_intel do
      url "$base/$(file x86_64-unknown-linux-musl.tar.gz)"
      sha256 "$linux_intel"
    end
  end

  def install
    bin.install "connect-util"
    generate_completions_from_executable(bin/"connect-util", "completions")
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/connect-util --version")
  end
end
RUBY

jq -n --arg version "$version" --arg description "$description" --arg homepage "$homepage" \
  --arg x64 "$base/$(file x86_64-pc-windows-msvc.zip)" --arg x64sum "$windows_intel" \
  --arg arm64 "$base/$(file aarch64-pc-windows-msvc.zip)" --arg arm64sum "$windows_arm" '{
    version: $version,
    description: $description,
    homepage: $homepage,
    license: "Apache-2.0",
    architecture: {
      "64bit": { url: $x64, hash: $x64sum },
      arm64: { url: $arm64, hash: $arm64sum }
    },
    bin: "connect-util.exe"
  }' > "$out/connect-util.json"
