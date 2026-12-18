#!/usr/bin/env bash
# Build the kernel and wrap it into a BIOS disk image.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BUILDER="${BUILDER:-$HOME/mvp-rust-os-builder}"

cd "$ROOT"
cargo +nightly build "$@"

cd "$BUILDER"
cargo run --release -- \
    "$ROOT/target/x86_64-unknown-none/debug/mvp_os" \
    "$BUILDER/tmp"
