#!/usr/bin/env bash
# Start the repo server and HTTPS proxy, then run the network smoke tests.
set -u
export PATH="$HOME/.cargo/bin:$PATH"
cd "$HOME/mvp-rust-os" || exit 1
pkill -f 'qemu-system-x86_6[4]' 2>/dev/null
pkill -f 'webproxy[.]py' 2>/dev/null
sleep 1
./scripts/serve-repo.sh > /tmp/repo-serve.log 2>&1 &
REPO_PID=$!
python3 scripts/webproxy.py > /tmp/webproxy.log 2>&1 &
PROXY_PID=$!
cleanup() {
    kill "$REPO_PID" "$PROXY_PID" 2>/dev/null
    wait "$REPO_PID" "$PROXY_PID" 2>/dev/null
}
trap cleanup EXIT
for _ in $(seq 1 40); do
    if (echo > /dev/tcp/127.0.0.1/8000) 2>/dev/null && (echo > /dev/tcp/127.0.0.1/8080) 2>/dev/null; then
        break
    fi
    sleep 0.5
done
status=0
for test in pacman-smoke.py net-smoke.py nettest.py; do
    echo "=== $test"
    if timeout 900 python3 "scripts/$test" > "/tmp/${test%.py}.log" 2>&1; then
        grep -E '^(PASS|FAIL|RESULT)' "/tmp/${test%.py}.log" | tail -8
    else
        echo "FAILED"
        tail -20 "/tmp/${test%.py}.log"
        status=1
    fi
done
exit $status
