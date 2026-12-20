#!/usr/bin/env bash
# Build Linux .deb and .rpm packages in Docker and verify clean installation
# plus live tmux detection inside fresh Ubuntu and Fedora containers.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
OUT_DIR="$(mktemp -d "${TMPDIR:-/tmp}/atm-pkg-smoke-XXXXXX")"

cleanup() {
  rm -rf "$OUT_DIR"
}
trap cleanup EXIT

echo "==> Building Linux .deb and .rpm packages via Docker..."
DOCKER_BUILDKIT=1 docker build \
  -f "$SCRIPT_DIR/pkg-builder.Dockerfile" \
  --target artifacts \
  --output "type=local,dest=$OUT_DIR" \
  "$REPO_ROOT"

ls -lh "$OUT_DIR"

cat > "$OUT_DIR/verify.sh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail

/usr/bin/atm --version
export HOME=/tmp/smoke-home
export XDG_CONFIG_HOME=/tmp/smoke-xdg
export TMUX_TMPDIR=/tmp/smoke-tmux
mkdir -p "$HOME" "$XDG_CONFIG_HOME" "$TMUX_TMPDIR"

/usr/bin/atm init
test -f "$XDG_CONFIG_HOME/atm/config.toml"

mkdir -p /sim
cp /sim-src/agent_sim.py /sim/agent_sim.py
chmod +x /sim/agent_sim.py
ln -sf /sim/agent_sim.py /sim/claude

tmux new-session -d -s smoke -n claude -x 120 -y 20 \
  "sh -c '/sim/claude --state waiting_permission --work-duration 20; true'"

out=""
for _ in $(seq 1 40); do
  out="$(/usr/bin/atm list --json)"
  if printf '%s' "$out" | grep -q '"agent": "claude"' || printf '%s' "$out" | grep -q '"agent":"claude"'; then
    if printf '%s' "$out" | grep -q 'waiting'; then
      echo "Verified live agent detection:"
      echo "$out"
      tmux kill-server 2>/dev/null || true
      exit 0
    fi
  fi
  sleep 0.2
done

echo "ERROR: atm list --json did not detect simulated claude pane:" >&2
echo "$out" >&2
/usr/bin/atm list --all-panes >&2 || true
tmux kill-server 2>/dev/null || true
exit 1
EOF
chmod +x "$OUT_DIR/verify.sh"

echo "==> Verifying .deb installation on fresh ubuntu:24.04..."
docker run --rm \
  -v "$OUT_DIR:/pkg:ro" \
  -v "$REPO_ROOT/e2e/sim:/sim-src:ro" \
  ubuntu:24.04 \
  bash -c '
    set -euo pipefail
    apt-get update >/dev/null
    DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends tmux python3 procps /pkg/atm-linux.deb >/dev/null
    exec /pkg/verify.sh
  '

echo "==> Verifying .rpm installation on fresh fedora:41..."
docker run --rm \
  -v "$OUT_DIR:/pkg:ro" \
  -v "$REPO_ROOT/e2e/sim:/sim-src:ro" \
  fedora:41 \
  bash -c '
    set -euo pipefail
    dnf install -y -q tmux python3 procps-ng /pkg/atm-linux.rpm
    exec /pkg/verify.sh
  '

echo "==> Package smoke tests passed (.deb and .rpm)."
