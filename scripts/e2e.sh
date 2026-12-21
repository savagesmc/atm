#!/usr/bin/env bash
# Unified runner for atm end-to-end tests.
# Usage:
#   ./scripts/e2e.sh local    [pytest args...]   # Native local PTY + tmux tests (macOS or Linux)
#   ./scripts/e2e.sh docker   [pytest args...]   # Full multi-host Docker Compose SSH + fault suite
#   ./scripts/e2e.sh packages                    # Clean .deb (Ubuntu) and .rpm (Fedora) install smoke tests
#   ./scripts/e2e.sh windows  [pytest args...]   # Vagrant Windows VM (ConPTY + MSI + bridged Docker SSH)
#   ./scripts/e2e.sh all                         # Run local, docker, and packages
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
COMPOSE_FILE="$REPO_ROOT/e2e/docker/docker-compose.yml"
WIN_BRIDGE_FILE="$REPO_ROOT/e2e/docker/docker-compose.win-bridge.yml"
VAGRANT_DIR="$REPO_ROOT/e2e/vagrant"

usage() {
  cat <<'EOF'
Usage: ./scripts/e2e.sh <mode> [extra pytest args...]

Modes:
  local     Build atm and run local PTY/tmux/CLI/hooks E2E tests natively (macOS or Linux).
  docker    Build and run the multi-host Docker Compose suite (local + Ubuntu SSH + Fedora SSH + fault).
  packages  Build Linux .deb and .rpm packages and verify clean install in Ubuntu and Fedora containers.
  windows   Start bridged Linux SSH containers and run Windows ConPTY + MSI + SSH tests in a Vagrant VM.
  all       Run local, docker, and packages sequentially.
EOF
}

compose_cmd() {
  if docker compose version >/dev/null 2>&1; then
    docker compose -f "$COMPOSE_FILE" "$@"
  elif command -v docker-compose >/dev/null 2>&1; then
    docker-compose -f "$COMPOSE_FILE" "$@"
  else
    echo "error: neither 'docker compose' nor 'docker-compose' is available" >&2
    exit 1
  fi
}

compose_win_bridge_cmd() {
  if docker compose version >/dev/null 2>&1; then
    docker compose -f "$COMPOSE_FILE" -f "$WIN_BRIDGE_FILE" "$@"
  elif command -v docker-compose >/dev/null 2>&1; then
    docker-compose -f "$COMPOSE_FILE" -f "$WIN_BRIDGE_FILE" "$@"
  else
    echo "error: neither 'docker compose' nor 'docker-compose' is available" >&2
    exit 1
  fi
}

run_local() {
  echo "==> Building atm binary..."
  (cd "$REPO_ROOT" && cargo build --locked)

  echo "==> Running local PTY E2E tests..."
  if command -v uv >/dev/null 2>&1; then
    uv run --with "pytest>=8.3,<10" --with "pyte>=0.8.2,<1" \
      pytest "$REPO_ROOT/e2e/tests" -m local "$@"
  elif command -v pytest >/dev/null 2>&1; then
    pytest "$REPO_ROOT/e2e/tests" -m local "$@"
  else
    echo "error: install 'uv' or 'pytest' + 'pyte' to run local E2E tests" >&2
    exit 1
  fi
}

run_docker() {
  cleanup_docker() {
    compose_cmd down -v --remove-orphans >/dev/null 2>&1 || true
  }
  trap cleanup_docker EXIT

  echo "==> Building Docker E2E images..."
  compose_cmd build

  echo "==> Running full multi-host E2E suite in Docker Compose..."
  if [ "$#" -gt 0 ]; then
    compose_cmd run --rm controller pytest /workspace/e2e/tests "$@"
  else
    compose_cmd run --rm controller pytest /workspace/e2e/tests
  fi

  cleanup_docker
  trap - EXIT
}

run_packages() {
  bash "$REPO_ROOT/e2e/docker/pkg-smoke.sh"
}

detect_vagrant_provider() {
  if [ -n "${ATM_VAGRANT_PROVIDER:-}" ]; then
    echo "$ATM_VAGRANT_PROVIDER"
    return
  fi
  if command -v prlctl >/dev/null 2>&1; then
    echo "parallels"
  elif [ "$(uname -s)" = "Linux" ] && command -v virsh >/dev/null 2>&1; then
    echo "libvirt"
  elif command -v VBoxManage >/dev/null 2>&1; then
    echo "virtualbox"
  elif command -v vmrun >/dev/null 2>&1; then
    echo "vmware_desktop"
  elif command -v virsh >/dev/null 2>&1; then
    echo "libvirt"
  else
    echo "virtualbox"
  fi
}

default_bridge_host_for_provider() {
  case "$1" in
    parallels) echo "10.211.55.2" ;;
    libvirt)
      local gw=""
      if command -v virsh >/dev/null 2>&1; then
        gw="$(virsh -c qemu:///system net-dumpxml vagrant-libvirt 2>/dev/null \
          | sed -n "s/.*<ip[^>]*address=['\"]\([^'\"]*\)['\"].*/\1/p" | head -n 1 || true)"
      fi
      echo "${gw:-192.168.121.1}"
      ;;
    virtualbox) echo "10.0.2.2" ;;
    *) echo "10.0.2.2" ;;
  esac
}

run_windows() {
  if ! command -v vagrant >/dev/null 2>&1; then
    cat >&2 <<'EOF'
error: 'vagrant' is not installed.

Install Vagrant for your hypervisor:
  macOS (Apple Silicon + Parallels):
    brew install --cask vagrant
    vagrant plugin install vagrant-parallels

  Linux (x86_64 + KVM / libvirt):
    # Install qemu-system-x86, libvirt-daemon-system, libvirt-clients, and vagrant
    vagrant plugin install vagrant-libvirt winrm winrm-fs winrm-elevated

  macOS/Linux (x86_64 + VirtualBox):
    brew install --cask vagrant virtualbox   # or distro packages

Then set ATM_WIN_BOX to your local Windows Vagrant box if not using the default,
and re-run: ./scripts/e2e.sh windows
EOF
    exit 1
  fi

  local provider bridge_host ubuntu_port fedora_port fedora_ctrl_port
  provider="$(detect_vagrant_provider)"
  ubuntu_port="${ATM_WIN_UBUNTU_PORT:-2221}"
  fedora_port="${ATM_WIN_FEDORA_PORT:-2222}"
  fedora_ctrl_port="${ATM_WIN_FEDORA_CTRL_PORT:-2223}"

  cleanup_windows() {
    rm -rf "$VAGRANT_DIR/.ephemeral"
    compose_win_bridge_cmd down -v --remove-orphans >/dev/null 2>&1 || true
  }
  trap cleanup_windows EXIT

  echo "==> Starting bridged Linux SSH containers (ubuntu:${ubuntu_port}, fedora:${fedora_port})..."
  compose_win_bridge_cmd build keygen remote-ubuntu remote-fedora
  compose_win_bridge_cmd up -d --wait remote-ubuntu remote-fedora

  # Export the ephemeral SSH private key into the synced workspace for the Windows guest.
  mkdir -p "$VAGRANT_DIR/.ephemeral"
  chmod 700 "$VAGRANT_DIR/.ephemeral"
  compose_win_bridge_cmd run --rm --no-deps --entrypoint /bin/sh keygen -c 'cat /ssh-keys/id_ed25519' \
    > "$VAGRANT_DIR/.ephemeral/id_ed25519"
  chmod 600 "$VAGRANT_DIR/.ephemeral/id_ed25519"

  echo "==> Booting Vagrant Windows VM (provider=${provider})..."
  (cd "$VAGRANT_DIR" && vagrant up --provider="$provider")

  # Resolve the bridge host IP after `vagrant up` so newly created libvirt
  # networks are visible to `virsh net-dumpxml`.
  bridge_host="${ATM_SSH_BRIDGE_HOST:-$(default_bridge_host_for_provider "$provider")}"
  echo "==> Using SSH bridge host ${bridge_host} (ubuntu:${ubuntu_port}, fedora:${fedora_port})..."

  echo "==> Uploading workspace archive and ephemeral SSH key to Windows VM..."
  local repo_tar="$VAGRANT_DIR/.ephemeral/atm-repo.tar.gz"
  tar -C "$REPO_ROOT" \
    --exclude='.git' \
    --exclude='target' \
    --exclude='dist' \
    --exclude='*.box' \
    --exclude='.pytest_cache' \
    --exclude='__pycache__' \
    --exclude='*.pyc' \
    --exclude='e2e/vagrant/.vagrant' \
    --exclude='e2e/vagrant/.ephemeral' \
    -czf "$repo_tar" .
  (cd "$VAGRANT_DIR" && vagrant upload "$repo_tar" "C:/tmp/atm-repo.tar.gz")
  (cd "$VAGRANT_DIR" && vagrant upload "$VAGRANT_DIR/.ephemeral/id_ed25519" "C:/tmp/atm-e2e-key")

  local extra_pytest=""
  if [ "$#" -gt 0 ]; then
    local arg
    for arg in "$@"; do
      extra_pytest="${extra_pytest},'${arg//\'/\'\'}'"
    done
    extra_pytest="-PytestArgs @(${extra_pytest#,})"
  fi

  local ps_script="$VAGRANT_DIR/.ephemeral/run-guest.ps1"
  cat > "$ps_script" <<EOF
\$ErrorActionPreference = 'Stop'
try {
  New-Item -ItemType Directory -Force -Path 'C:\workspace' | Out-Null
  foreach (\$d in @('src', 'tests', 'e2e', 'packaging')) {
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue (Join-Path 'C:\workspace' \$d)
  }
  \$prev = \$ErrorActionPreference
  \$ErrorActionPreference = 'Continue'
  tar.exe -xzf 'C:\tmp\atm-repo.tar.gz' -C 'C:\workspace'
  \$tarExit = \$LASTEXITCODE
  \$ErrorActionPreference = \$prev
  if (\$tarExit -ne 0) { throw "tar extract failed with exit code \$tarExit" }

  & 'C:\workspace\e2e\vagrant\run-windows-e2e.ps1' \`
    -RepoRoot 'C:\workspace' \`
    -BridgeHost '${bridge_host}' \`
    -KeyFile 'C:\tmp\atm-e2e-key' \`
    -UbuntuPort ${ubuntu_port} \`
    -FedoraPort ${fedora_port} \`
    -FedoraCtrlPort ${fedora_ctrl_port} ${extra_pytest}
} finally {
  Remove-Item -Force -ErrorAction SilentlyContinue 'C:\tmp\atm-e2e-key', 'C:\tmp\atm-repo.tar.gz', 'C:\tmp\run-guest.ps1'
}
EOF
  (cd "$VAGRANT_DIR" && vagrant upload "$ps_script" "C:/tmp/run-guest.ps1")

  echo "==> Executing Windows E2E suite inside Vagrant VM..."
  if [ "${ATM_VAGRANT_COMM:-winrm}" = "ssh" ]; then
    (cd "$VAGRANT_DIR" && vagrant ssh -c 'powershell -NoProfile -ExecutionPolicy Bypass -File C:\tmp\run-guest.ps1')
  else
    (cd "$VAGRANT_DIR" && vagrant winrm -s cmd -c 'powershell -NoProfile -ExecutionPolicy Bypass -File C:\tmp\run-guest.ps1')
  fi

  cleanup_windows
  trap - EXIT
}

if [ "$#" -lt 1 ]; then
  usage
  exit 2
fi

MODE="$1"
shift

case "$MODE" in
  local)
    run_local "$@"
    ;;
  docker)
    run_docker "$@"
    ;;
  packages)
    run_packages
    ;;
  windows)
    run_windows "$@"
    ;;
  all)
    run_local
    run_docker
    run_packages
    ;;
  -h|--help|help)
    usage
    ;;
  *)
    echo "error: unknown mode '$MODE'" >&2
    usage >&2
    exit 2
    ;;
esac
