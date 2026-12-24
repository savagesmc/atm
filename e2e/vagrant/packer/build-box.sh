#!/usr/bin/env bash
# Build a clean Windows 11 Pro ARM64 Vagrant box for Parallels from a Microsoft ISO.
#
# Usage:
#   ./e2e/vagrant/packer/build-box.sh <path-to-Win11-ARM64.iso> [options]
#
# Options:
#   --box-name <NAME>   Vagrant box name (default: parallels/windows-11-arm64)
#   --no-add            Build the .box file without running `vagrant box add`
#   -h, --help          Show this help message
#
# Download the ISO from https://www.microsoft.com/software-download/windows11arm64
set -euo pipefail

BOX_NAME="parallels/windows-11-arm64"
ADD_BOX=1
ISO_PATH=""
PACKER_DIR="$(cd "$(dirname "$0")" && pwd)"
BOX_FILE="$PACKER_DIR/output/windows-11-arm64-parallels.box"

usage() {
  sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --box-name)
      [ "$#" -ge 2 ] || { echo "error: --box-name requires a value" >&2; exit 2; }
      BOX_NAME="$2"
      shift 2
      ;;
    --no-add)
      ADD_BOX=0
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    -*)
      echo "error: unknown option '$1'" >&2
      usage >&2
      exit 2
      ;;
    *)
      [ -z "$ISO_PATH" ] || { echo "error: unexpected extra argument '$1'" >&2; exit 2; }
      ISO_PATH="$1"
      shift
      ;;
  esac
done

[ -n "$ISO_PATH" ] || { echo "error: missing required <path-to-Win11-ARM64.iso>" >&2; usage >&2; exit 2; }
[ -f "$ISO_PATH" ] || { echo "error: ISO not found at '$ISO_PATH'" >&2; exit 1; }
for tool in packer prlctl shasum; do
  command -v "$tool" >/dev/null 2>&1 || { echo "error: '$tool' not found on PATH" >&2; exit 1; }
done
if [ "$ADD_BOX" -eq 1 ]; then
  command -v vagrant >/dev/null 2>&1 || { echo "error: 'vagrant' not found; install it or pass --no-add" >&2; exit 1; }
fi
if [ -e "$PACKER_DIR/output" ]; then
  echo "error: '$PACKER_DIR/output' exists from an earlier build; remove it first" >&2
  exit 1
fi

ISO_ABS="$(cd "$(dirname "$ISO_PATH")" && pwd)/$(basename "$ISO_PATH")"
echo "==> Hashing $ISO_ABS..."
ISO_SHA256="$(shasum -a 256 "$ISO_ABS" | awk '{print $1}')"

cd "$PACKER_DIR"
packer init windows-11-arm64.pkr.hcl
packer build \
  -var "iso_url=file://$ISO_ABS" \
  -var "iso_checksum=sha256:$ISO_SHA256" \
  windows-11-arm64.pkr.hcl

# The box holds its own copy of the VM; the exported .pvm is no longer needed.
rm -rf "$PACKER_DIR/output/vm"
ls -lh "$BOX_FILE"

[ "$ADD_BOX" -eq 1 ] || exit 0
echo "==> Registering Vagrant box '$BOX_NAME'..."
vagrant box add --force --name "$BOX_NAME" "$BOX_FILE"
echo "==> Done. Run the Windows E2E suite with:"
echo "  ./scripts/e2e.sh windows"
