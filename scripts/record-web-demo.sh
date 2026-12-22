#!/usr/bin/env sh
# Record a reproducible interactive web workspace demo of `atm serve` into docs/assets/usage.gif.
#
# Usage:
#   ./scripts/record-web-demo.sh [--mp4] [--keyframes-dir DIR]
#
# Runs against an isolated tmux server (TMUX_TMPDIR=/tmp/atmt-*) and a temporary
# fake HOME so it never touches your active tmux server or real directories.
set -eu

SCRIPT_DIR="$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)"
REPO_ROOT="$(CDPATH='' cd -- "$SCRIPT_DIR/.." && pwd)"
OUT_DIR="$REPO_ROOT/docs/assets"

WANT_MP4=0
KEYFRAMES_DIR=""

while [ "$#" -gt 0 ]; do
  case "$1" in
    --mp4)
      WANT_MP4=1
      shift
      ;;
    --keyframes-dir)
      KEYFRAMES_DIR="$2"
      shift 2
      ;;
    -h|--help)
      sed -n '2,9p' "$0" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      exit 2
      ;;
  esac
done

mkdir -p "$OUT_DIR"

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
  "$REPO_ROOT/e2e/demo/record_web_demo.py" \
  --atm-bin "$ATM_BIN" \
  --gif "$OUT_DIR/usage.gif"

if [ "$WANT_MP4" -eq 1 ]; then
  set -- "$@" --mp4 "$OUT_DIR/usage.mp4"
fi
if [ -n "$KEYFRAMES_DIR" ]; then
  set -- "$@" --keyframes-dir "$KEYFRAMES_DIR"
fi

if command -v uv >/dev/null 2>&1; then
  exec uv run --with "playwright>=1.48,<2" --with "pillow>=10.0,<13" --with "pyte>=0.8.2,<1" python3 "$@"
else
  exec python3 "$@"
fi
