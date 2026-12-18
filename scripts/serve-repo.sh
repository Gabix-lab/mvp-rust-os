#!/usr/bin/env bash
# Build the package repository and serve it to QEMU on host port 8000.
# QEMU slirp exposes the host loopback as 10.0.2.2.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REPO="$ROOT/repo"
PORT="${PORT:-8000}"

cargo +stable run --release --quiet \
    --target x86_64-unknown-linux-gnu \
    --manifest-path "$ROOT/tools/repo-gen/Cargo.toml" -- "$REPO"

echo "serving $REPO on http://0.0.0.0:$PORT (guest: http://10.0.2.2:$PORT)"
cd "$REPO"
exec python3 -m http.server "$PORT" --bind 0.0.0.0
