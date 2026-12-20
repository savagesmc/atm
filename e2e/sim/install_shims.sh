#!/usr/bin/env sh
# Install executable agent simulator shims into a target bin directory.
# Usage: install_shims.sh <target_bin_dir> <path_to_agent_sim_py>
set -eu

if [ "$#" -ne 2 ]; then
  echo "usage: $0 <target_bin_dir> <path_to_agent_sim_py>" >&2
  exit 2
fi

BIN_DIR="$1"
SIM_PY="$2"

mkdir -p "$BIN_DIR"
chmod +x "$SIM_PY"

for agent in claude codex opencode pi hermes agy my-agent-cli; do
  ln -sf "$SIM_PY" "$BIN_DIR/$agent"
done
