#!/usr/bin/env python3
"""End-to-end internet test: HTTPS through the host proxy, plus a redirect.

Starts scripts/serve-repo.sh and scripts/webproxy.py when they are not already
running, boots the OS, installs Firefox with pacman, then loads

  * https://example.com/  (TLS done by the host proxy)
  * wikipedia.org         (plain HTTP 301 -> HTTPS via the proxy)
"""
import os
import socket
import subprocess
import sys
import time

BUILDER = os.environ.get("BUILDER", os.path.expanduser("~/mvp-rust-os-builder"))
sys.path.insert(0, os.path.join(BUILDER, "tmp"))
from qtest import Qmp, IMAGE, QMP, SER, pixel  # noqa: E402

ROOT = os.path.expanduser("~/mvp-rust-os")
FAILS = []


def check(name, ok, detail=""):
    print(("PASS  " if ok else "FAIL  ") + name + (("  [" + detail + "]") if detail else ""))
    if not ok:
        FAILS.append(name)


def port_open(port, timeout=0.5):
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=timeout):
            return True
    except OSError:
        return False


def ensure(port, args, name):
    if port_open(port):
        print(f"using running {name} on port {port}")
        return None
    log = open(f"/tmp/nettest-{name}.log", "wb")
    server = subprocess.Popen(args, cwd=ROOT, stdout=log, stderr=log)
    deadline = time.time() + 120
    while time.time() < deadline:
        if port_open(port):
            print(f"started {name} on port {port}")
            return server
        if server.poll() is not None:
            print(f"{name} failed to start, see /tmp/nettest-{name}.log")
            return None
        time.sleep(0.4)
    return server


def serial():
    try:
        return open(SER, errors="replace").read()
    except FileNotFoundError:
        return ""


def wait_for(text, timeout):
    deadline = time.time() + timeout
    while time.time() < deadline:
        if text in serial():
            return True
        time.sleep(0.5)
    return False


def start():
    for path in (QMP, SER):
        if os.path.exists(path):
            os.unlink(path)
    args = [
        "qemu-system-x86_64", "-accel", "tcg", "-m", "512M",
        "-drive", "format=raw,file=" + IMAGE,
        "-netdev", "user,id=net0",
        "-device", "virtio-net-pci,netdev=net0",
        "-display", "none",
        "-serial", "file:" + SER,
        "-qmp", "unix:" + QMP + ",server,nowait",
        "-no-reboot", "-no-shutdown",
    ]
    qemu = subprocess.Popen(args, stdout=subprocess.DEVNULL, stderr=subprocess.STDOUT)
    time.sleep(6)
    return qemu, Qmp(QMP)


def main():
    if not os.path.exists(IMAGE):
        print("missing image:", IMAGE)
        return 2
    repo = ensure(
        8000,
        ["env", "PORT=8000", os.path.join(ROOT, "scripts", "serve-repo.sh")],
        "repo",
    )
    proxy = ensure(
        8080,
        ["python3", os.path.join(ROOT, "scripts", "webproxy.py"), "8080"],
        "webproxy",
    )
    if not port_open(8000) or not port_open(8080):
        print("helpers unavailable")
        return 2

    qemu, q = start()
    try:
        check("desktop ready", wait_for("RUST OS: interrupts enabled", 60))
        check("virtio-net up", wait_for("NET: smoltcp up", 10))

        q.abs_move(430, 700, 1280, 720)
        time.sleep(0.15)
        q.button(True)
        time.sleep(0.15)
        q.button(False)
        time.sleep(0.5)

        q.type_text("pacman -sy\n")
        check("repo synced", wait_for("PACMAN: synchronized 2 packages", 60))

        q.type_text("pacman -s firefox\n")
        check("firefox installed", wait_for("PACMAN: installed firefox", 40))

        # HTTPS is proxied by the host because the guest has no TLS stack.
        q.type_text("firefox https://example.com\n")
        check(
            "https page opened",
            wait_for("BROWSER: opened Example Domain", 90),
        )
        check(
            "https response 200",
            "HTTP: 200 577 bytes" in serial(),
        )
        # The page log line lands before the window is painted, so sample the
        # emptied margin a few times instead of trusting a single dump.
        seen = None
        for _ in range(10):
            w, h, pix = q.shot("/tmp/net-https.ppm")
            seen = pixel(pix, w, 1245, 500)
            if seen == (238, 238, 238):
                break
            time.sleep(0.4)
        check("browser page rendered", seen == (238, 238, 238), str(seen))
        # A plain HTTP site that redirects to HTTPS exercises hostname lookup,
        # the 301 Location header and the proxy in one go. The browser took the
        # focus, so click the Terminal taskbar button again first.
        q.abs_move(458, 700, 1280, 720)
        time.sleep(0.15)
        q.button(True)
        time.sleep(0.15)
        q.button(False)
        time.sleep(0.6)
        q.type_text("firefox wikipedia.org\n")
        check(
            "redirect page opened",
            wait_for("BROWSER: opened Wikimedia Foundation", 160),
        )
        check("redirect followed", "HTTP: redirect -> https://wikipedia.org/" in serial())
        check(
            "proxy final url shown",
            "BROWSER: rendered https://www.wikipedia.org/" in serial(),
        )
        q.shot("/tmp/net-wiki.ppm")

        check("no CPU exception", "CPU EXCEPTION" not in serial())
        check("no kernel panic", "KERNEL PANIC" not in serial())
    finally:
        qemu.terminate()
        try:
            qemu.wait(timeout=3)
        except subprocess.TimeoutExpired:
            qemu.kill()
        for server in (proxy, repo):
            if server is not None:
                server.terminate()
                try:
                    server.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    server.kill()

    if FAILS:
        print()
        print("FAILED:", ", ".join(FAILS))
        print("serial log:", SER)
        return 1
    print()
    print("all internet tests passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
