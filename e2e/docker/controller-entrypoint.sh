#!/usr/bin/env bash
set -euo pipefail

mkdir -p "$HOME/.ssh"
chmod 700 "$HOME/.ssh"

if [ ! -f /ssh-keys/id_ed25519 ]; then
  echo "error: expected ephemeral SSH key at /ssh-keys/id_ed25519" >&2
  exit 1
fi

cp /ssh-keys/id_ed25519 "$HOME/.ssh/id_ed25519"
cp /ssh-keys/id_ed25519.pub "$HOME/.ssh/id_ed25519.pub"
chmod 600 "$HOME/.ssh/id_ed25519"
chmod 644 "$HOME/.ssh/id_ed25519.pub"

cat > "$HOME/.ssh/config" <<'EOF'
Host remote-ubuntu remote-fedora
  User testuser
  IdentityFile ~/.ssh/id_ed25519
  IdentitiesOnly yes
  StrictHostKeyChecking no
  UserKnownHostsFile /dev/null
  LogLevel ERROR
EOF
chmod 600 "$HOME/.ssh/config"

exec "$@"
