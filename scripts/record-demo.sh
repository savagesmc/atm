#!/usr/bin/env sh
# Record a reproducible interactive demo of atm into docs/assets/demo.gif.
#
# Usage:
#   ./scripts/record-demo.sh [local|docker] [--mp4] [--cast] [--keyframes-dir DIR]
#
# Modes:
#   local   Run locally against an isolated tmux server (TMUX_TMPDIR=/tmp/atmt-*).
#           Does not touch your active tmux server.
#   docker  Run inside the isolated 3-host Docker Compose network (local + Ubuntu + Fedora SSH).
set -eu

SCRIPT_DIR="$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)"
REPO_ROOT="$(CDPATH='' cd -- "$SCRIPT_DIR/.." && pwd)"
OUT_DIR="$REPO_ROOT/docs/assets"

MODE="local"
if [ "$#" -gt 0 ]; then
  case "$1" in
    local|docker)
      MODE="$1"
      shift
      ;;
    -h|--help)
      sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
  esac
fi

EXTRA_ARGS=""
WANT_MP4=0
WANT_CAST=0
KEYFRAMES_DIR=""

while [ "$#" -gt 0 ]; do
  case "$1" in
    --mp4)
      WANT_MP4=1
      shift
      ;;
    --cast)
      WANT_CAST=1
      shift
      ;;
    --keyframes-dir)
      KEYFRAMES_DIR="$2"
      shift 2
      ;;
    -h|--help)
      sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      exit 2
      ;;
  esac
done

mkdir -p "$OUT_DIR"

if [ "$MODE" = "local" ]; then
  for cmd in tmux ffmpeg; do
    if ! command -v "$cmd" >/dev/null 2>&1; then
      echo "Missing required tool: $cmd" >&2
      exit 1
    fi
  done

  ATM_BIN="$REPO_ROOT/target/release/atm"
  if [ ! -x "$ATM_BIN" ]; then
    echo "Building release binary..."
    (cd "$REPO_ROOT" && cargo build --release --locked)
  fi

  set -- \
    "$REPO_ROOT/e2e/demo/record_demo.py" \
    --atm-bin "$ATM_BIN" \
    --gif "$OUT_DIR/demo.gif"

  if [ "$WANT_MP4" -eq 1 ]; then
    set -- "$@" --mp4 "$OUT_DIR/demo.mp4"
  fi
  if [ "$WANT_CAST" -eq 1 ]; then
    set -- "$@" --cast "$OUT_DIR/demo.cast"
  fi
  if [ -n "$KEYFRAMES_DIR" ]; then
    set -- "$@" --keyframes-dir "$KEYFRAMES_DIR"
  fi

  if command -v uv >/dev/null 2>&1; then
    exec uv run --with "pyte>=0.8.2,<1" --with "pillow>=10.0,<13" python3 "$@"
  else
    exec python3 "$@"
  fi
fi

# Docker multi-host recording mode
if ! command -v docker >/dev/null 2>&1; then
  echo "Missing required tool: docker" >&2
  exit 1
fi

COMPOSE_FILE="$REPO_ROOT/e2e/docker/docker-compose.yml"
DEMO_OVERRIDE="$REPO_ROOT/e2e/demo/docker-compose.demo.yml"

cleanup_docker() {
  docker compose -f "$COMPOSE_FILE" -f "$DEMO_OVERRIDE" down -v --remove-orphans >/dev/null 2>&1 || true
}
trap cleanup_docker EXIT

docker compose -f "$COMPOSE_FILE" -f "$DEMO_OVERRIDE" build demo-recorder remote-ubuntu remote-fedora keygen

set -- python3 /workspace/e2e/demo/record_demo.py --docker-remotes --gif /output/demo.gif
if [ "$WANT_MP4" -eq 1 ]; then
  set -- "$@" --mp4 /output/demo.mp4
fi
if [ "$WANT_CAST" -eq 1 ]; then
  set -- "$@" --cast /output/demo.cast
fi

docker compose -f "$COMPOSE_FILE" -f "$DEMO_OVERRIDE" run --rm demo-recorder "$@"
