#!/usr/bin/env bash
# Package a stopped Parallels Desktop Windows VM into a Vagrant box for vagrant-parallels.
#
# Usage:
#   ./e2e/vagrant/package-parallels-box.sh <vm-name> [options]
#
# Options:
#   --box-name <NAME>   Vagrant box name (default: parallels/windows-11-arm64)
#   --output <PATH>     Output .box file path (default: ./win11-arm64-parallels.box)
#   --no-compact        Skip prl_disk_tool disk compaction
#   --no-add            Build the .box archive without running `vagrant box add`
#   -h, --help          Show this help message
set -euo pipefail

BOX_NAME="parallels/windows-11-arm64"
OUTPUT_PATH="./win11-arm64-parallels.box"
COMPACT=1
ADD_BOX=1
VM_NAME=""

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
    --output)
      [ "$#" -ge 2 ] || { echo "error: --output requires a value" >&2; exit 2; }
      OUTPUT_PATH="$2"
      shift 2
      ;;
    --no-compact)
      COMPACT=0
      shift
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
      if [ -n "$VM_NAME" ]; then
        echo "error: unexpected extra argument '$1'" >&2
        exit 2
      fi
      VM_NAME="$1"
      shift
      ;;
  esac
done

if [ -z "$VM_NAME" ]; then
  echo "error: missing required <vm-name> argument" >&2
  usage >&2
  exit 2
fi

if ! command -v prlctl >/dev/null 2>&1; then
  echo "error: 'prlctl' not found. Install Parallels Desktop first." >&2
  exit 1
fi

VM_INFO="$(prlctl list -i "$VM_NAME" 2>&1)" || {
  echo "error: failed to inspect Parallels VM '$VM_NAME':" >&2
  echo "$VM_INFO" >&2
  exit 1
}

VM_STATE="$(printf '%s\n' "$VM_INFO" | awk -F': ' '/^State:/ {print $2; exit}' | tr -d '\r')"
if [ "$VM_STATE" != "stopped" ]; then
  echo "error: VM '$VM_NAME' is in state '${VM_STATE:-unknown}'; shut it down cleanly (stopped) before packaging." >&2
  exit 1
fi

PVM_PATH="$(printf '%s\n' "$VM_INFO" | awk -F': ' '/^Home:/ {print $2; exit}' | tr -d '\r' | sed 's:/*$::')"
if [ -z "$PVM_PATH" ] || [ ! -d "$PVM_PATH" ]; then
  echo "error: could not locate .pvm bundle at '${PVM_PATH:-<empty>}'" >&2
  exit 1
fi

MAC_RAW="$(printf '%s\n' "$VM_INFO" | grep -E '^\s*net0 ' | sed -n 's/.*mac=\([0-9A-Fa-f:-]*\).*/\1/p' | head -n 1)"
MAC="$(printf '%s' "$MAC_RAW" | tr -d ':-' | tr '[:lower:]' '[:upper:]')"
if [ "${#MAC}" -ne 12 ]; then
  echo "error: could not parse 12-hex-digit MAC address from net0 (got '${MAC_RAW:-<empty>}')" >&2
  exit 1
fi

# Resolve output path to absolute before changing directories.
OUT_DIR="$(cd "$(dirname "$OUTPUT_PATH")" && pwd)"
OUT_FILE="$OUT_DIR/$(basename "$OUTPUT_PATH")"

STAGE="$(mktemp -d "${TMPDIR:-/tmp}/atm-prl-box-XXXXXX")"
cleanup() {
  rm -rf "$STAGE"
}
trap cleanup EXIT

PVM_BASENAME="$(basename "$PVM_PATH")"
echo "==> VM:        $VM_NAME"
echo "==> Bundle:    $PVM_PATH"
echo "==> MAC:       $MAC"
echo "==> Output:    $OUT_FILE"

echo "==> Copying .pvm bundle into staging directory..."
cp -a "$PVM_PATH" "$STAGE/$PVM_BASENAME"

# Remove transient Parallels log/lock files from the staged copy.
rm -f "$STAGE/$PVM_BASENAME"/*.log "$STAGE/$PVM_BASENAME"/*.lck 2>/dev/null || true

if [ "$COMPACT" -eq 1 ] && command -v prl_disk_tool >/dev/null 2>&1; then
  for hdd in "$STAGE/$PVM_BASENAME"/*.hdd; do
    if [ -e "$hdd" ]; then
      echo "==> Compacting virtual disk $(basename "$hdd")..."
      prl_disk_tool compact --hdd "$hdd" || true
    fi
  done
fi

cat > "$STAGE/metadata.json" <<'EOF'
{
  "provider": "parallels"
}
EOF

cat > "$STAGE/Vagrantfile" <<EOF
Vagrant.configure("2") do |config|
  config.vm.base_mac = "${MAC}"
  config.vm.guest = :windows
  config.vm.communicator = :winrm
end
EOF

echo "==> Creating Vagrant box archive at $OUT_FILE..."
tar -C "$STAGE" -czf "$OUT_FILE" "$PVM_BASENAME" metadata.json Vagrantfile
ls -lh "$OUT_FILE"

if [ "$ADD_BOX" -eq 1 ]; then
  if ! command -v vagrant >/dev/null 2>&1; then
    echo "warning: 'vagrant' not found; skipping 'vagrant box add'. Register manually after installing Vagrant:" >&2
    echo "  vagrant box add --force --name '$BOX_NAME' '$OUT_FILE'" >&2
    exit 0
  fi
  echo "==> Registering Vagrant box '$BOX_NAME'..."
  vagrant box add --force --name "$BOX_NAME" "$OUT_FILE"
  echo "==> Done. Run Windows E2E tests with:"
  echo "  ATM_WIN_BOX='$BOX_NAME' ./scripts/e2e.sh windows"
fi
