#!/bin/sh
# Generates a Homebrew Formula (Formula/atm.rb) from a release tag and SHA256SUMS.txt.
# Usage:
#   ./packaging/homebrew/generate-formula.sh <tag> <sha256sums_path> [output_path] [repo]

set -eu

if [ "$#" -lt 2 ]; then
    printf 'usage: %s <tag> <sha256sums_path> [output_path] [repo]\n' "$0" >&2
    exit 1
fi

TAG="$1"
SUMS_FILE="$2"
OUT_FILE="${3:-atm.rb}"
REPO="${4:-savagesmc/atm}"
VERSION="${TAG#v}"

lookup_sha() {
    asset="$1"
    sha="$(awk -v name="$asset" '$2 == name || $2 == "*" name {print $1; exit}' "$SUMS_FILE")"
    if [ -z "$sha" ]; then
        printf 'error: checksum not found for %s in %s\n' "$asset" "$SUMS_FILE" >&2
        exit 1
    fi
    printf '%s' "$sha"
}

MACOS_ARM_ASSET="atm-${TAG}-aarch64-apple-darwin.tar.gz"
MACOS_X64_ASSET="atm-${TAG}-x86_64-apple-darwin.tar.gz"
LINUX_ARM_ASSET="atm-${TAG}-aarch64-unknown-linux-gnu.tar.gz"
LINUX_X64_ASSET="atm-${TAG}-x86_64-unknown-linux-gnu.tar.gz"

MACOS_ARM_SHA="$(lookup_sha "$MACOS_ARM_ASSET")"
MACOS_X64_SHA="$(lookup_sha "$MACOS_X64_ASSET")"
LINUX_ARM_SHA="$(lookup_sha "$LINUX_ARM_ASSET")"
LINUX_X64_SHA="$(lookup_sha "$LINUX_X64_ASSET")"

BASE_URL="https://github.com/${REPO}/releases/download/${TAG}"

cat > "$OUT_FILE" <<EOF
class Atm < Formula
  desc "Agentic Tmux Manager - monitor and control AI coding agents across local and remote tmux sessions"
  homepage "https://github.com/${REPO}"
  version "${VERSION}"
  license "MIT"

  on_macos do
    if Hardware::CPU.arm?
      url "${BASE_URL}/${MACOS_ARM_ASSET}"
      sha256 "${MACOS_ARM_SHA}"
    else
      url "${BASE_URL}/${MACOS_X64_ASSET}"
      sha256 "${MACOS_X64_SHA}"
    end
  end

  on_linux do
    if Hardware::CPU.arm?
      url "${BASE_URL}/${LINUX_ARM_ASSET}"
      sha256 "${LINUX_ARM_SHA}"
    else
      url "${BASE_URL}/${LINUX_X64_ASSET}"
      sha256 "${LINUX_X64_SHA}"
    end
  end

  def install
    bin.install "atm"
    doc.install "README.md", "LICENSE"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/atm --version")
  end
end
EOF
