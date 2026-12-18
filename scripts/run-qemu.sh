#!/usr/bin/env bash
# Run the OS in QEMU with a virtio-net NIC. QEMU user networking maps the host
# loopback to 10.0.2.2, which is where scripts/serve-repo.sh listens on port
# 8000 and scripts/webproxy.py on port 8080.
#
# Both helper servers are started automatically when nothing is already
# listening on their port, so `pacman -sy` and HTTPS browsing work out of the
# box. They are stopped again when this script exits. Set START_REPO=0 and/or
# START_PROXY=0 to skip them.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BUILDER="${BUILDER:-$HOME/mvp-rust-os-builder}"
IMAGE="${1:-$BUILDER/tmp/mvp_os-bios.img}"
DATA="${DATA:-$BUILDER/tmp/mvp_os-data.img}"
PORT="${PORT:-8000}"
PROXY_PORT="${PROXY_PORT:-8080}"
START_REPO="${START_REPO:-1}"
START_PROXY="${START_PROXY:-1}"

REPO_PID=""
PROXY_PID=""
QEMU_PID=""

cleanup() {
    for pid in "$QEMU_PID" "$PROXY_PID" "$REPO_PID"; do
        if [[ -n "$pid" ]] && kill -0 "$pid" 2>/dev/null; then
            kill "$pid" 2>/dev/null || true
            wait "$pid" 2>/dev/null || true
        fi
    done
}
trap cleanup EXIT INT TERM HUP

port_busy() {
    timeout 1 bash -c "exec 3<>/dev/tcp/127.0.0.1/$1" 2>/dev/null
}

start_helper() {
    # start_helper <name> <port> <command...>
    local name="$1" port="$2"
    shift 2
    HELPER_PID=""
    if port_busy "$port"; then
        echo "$name already listening on port $port"
        return
    fi
    echo "starting $name on port $port..."
    "$@" >"/tmp/mvp-$name.log" 2>&1 &
    HELPER_PID=$!
    for _ in $(seq 1 200); do
        if port_busy "$port"; then
            return
        fi
        if ! kill -0 "$HELPER_PID" 2>/dev/null; then
            echo "$name failed; see /tmp/mvp-$name.log" >&2
            HELPER_PID=""
            return
        fi
        sleep 0.3
    done
}

if [[ "$START_REPO" == "1" ]]; then
    start_helper repo "$PORT" env PORT="$PORT" "$ROOT/scripts/serve-repo.sh"
    REPO_PID="$HELPER_PID"
fi

if [[ "$START_PROXY" == "1" ]]; then
    start_helper webproxy "$PROXY_PORT" python3 "$ROOT/scripts/webproxy.py" "$PROXY_PORT"
    PROXY_PID="$HELPER_PID"
fi

# The data disk keeps the filesystem between boots. A blank image is created
# on first use; it is never recreated, or saved files would be lost.
if [[ ! -f "$DATA" ]]; then
    truncate -s 8M "$DATA"
    echo "created data disk $DATA"
fi

qemu-system-x86_64 \
    -accel tcg \
    -m 512M \
    -drive "format=raw,file=$IMAGE" \
    -drive "format=raw,file=$DATA,if=virtio" \
    -netdev user,id=net0 \
    -device virtio-net-pci,netdev=net0 \
    -serial stdio \
    -no-reboot -no-shutdown &
QEMU_PID=$!
wait "$QEMU_PID"
