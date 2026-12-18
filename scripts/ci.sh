#!/usr/bin/env bash
# Continuous integration for the whole package: host unit tests for the pure
# modules, then the kernel build, the QEMU regression suite and the network
# suite. Logs are written under $HOME/logs so a WSL restart cannot lose them.
set -u
export PATH="$HOME/.cargo/bin:$PATH"
ROOT="$HOME/mvp-rust-os"
BUILDER="$HOME/mvp-rust-os-builder/tmp"
LOGS="$HOME/logs"
mkdir -p "$LOGS"
status=0

echo "=== host unit tests (font, png, util)"
# Run from the home directory so the kernel's .cargo/config.toml (build-std,
# no_std target) does not apply to the host test crate.
(cd "$HOME" && cargo test --manifest-path "$ROOT/host-tests/Cargo.toml") || status=1

echo "=== kernel build"
bash "$ROOT/scripts/build.sh" > "$LOGS/ci-build.log" 2>&1 || {
    echo "BUILD FAILED"
    tail -25 "$LOGS/ci-build.log"
    exit 1
}
tail -1 "$LOGS/ci-build.log"

echo "=== desktop regression"
(cd "$BUILDER" && bash run-regression.sh > "$LOGS/ci-regression.log" 2>&1) || status=1
grep -E '^(===|PASS|FAIL|RESULT)' "$LOGS/ci-regression.log" | tail -40

echo "=== network suite"
bash "$ROOT/scripts/run-net-tests.sh" > "$LOGS/ci-network.log" 2>&1 || status=1
grep -E '^(===|PASS|FAIL|RESULT)' "$LOGS/ci-network.log" | tail -25

if [ "$status" -eq 0 ]; then
    echo "CI: all green"
else
    echo "CI: failures above"
fi
exit "$status"
