#!/usr/bin/env python3
"""End-to-end pacman test: sync the HTTP repo and install firefox in QEMU.

Requires scripts/serve-repo.sh to be running on host port 8000 and a freshly
built image from scripts/build.sh.

    python3 scripts/pacman-smoke.py
"""

import json
import os
import socket
import subprocess
import sys
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BUILDER = os.environ.get("BUILDER", os.path.expanduser("~/mvp-rust-os-builder"))
IMAGE = os.path.join(BUILDER, "tmp", "mvp_os-bios.img")
SER = "/tmp/mvp-pacman-serial.log"
QMP = "/tmp/mvp-pacman-qmp.sock"

FAILS = []


def check(name, ok, detail=""):
    print(("PASS  " if ok else "FAIL  ") + name + (("  [" + detail + "]") if detail else ""))
    if not ok:
        FAILS.append(name)


class Qmp:
    def __init__(self, path):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        for _ in range(200):
            try:
                self.sock.connect(path)
                break
            except OSError:
                time.sleep(0.05)
        else:
            raise RuntimeError("QMP socket never appeared")
        self.sock.settimeout(10)
        self.buf = b""
        self._read()
        self.cmd("qmp_capabilities")

    def _read(self):
        while b"\n" not in self.buf:
            chunk = self.sock.recv(65536)
            if not chunk:
                raise RuntimeError("QMP connection closed")
            self.buf += chunk
        line, self.buf = self.buf.split(b"\n", 1)
        return json.loads(line)

    def cmd(self, name, args=None):
        message = {"execute": name}
        if args is not None:
            message["arguments"] = args
        self.sock.sendall(json.dumps(message).encode() + b"\n")
        while True:
            reply = self._read()
            if "return" in reply:
                return reply["return"]
            if "error" in reply:
                raise RuntimeError(name + ": " + repr(reply["error"]))

    def key(self, name, down, hold=0.03):
        self.cmd(
            "input-send-event",
            {
                "events": [
                    {
                        "type": "key",
                        "data": {"down": down, "key": {"type": "qcode", "data": name}},
                    }
                ]
            },
        )
        time.sleep(hold)

    def click(self, x, y, w=1280, h=720):
        ax = max(0, min(32767, round(x * 32767 / (w - 1))))
        ay = max(0, min(32767, round(y * 32767 / (h - 1))))
        self.cmd(
            "input-send-event",
            {
                "events": [
                    {"type": "abs", "data": {"axis": "x", "value": ax}},
                    {"type": "abs", "data": {"axis": "y", "value": ay}},
                ]
            },
        )
        time.sleep(0.1)
        self.cmd(
            "input-send-event",
            {"events": [{"type": "btn", "data": {"down": True, "button": "left"}}]},
        )
        time.sleep(0.1)
        self.cmd(
            "input-send-event",
            {"events": [{"type": "btn", "data": {"down": False, "button": "left"}}]},
        )
        time.sleep(0.2)

    def type_text(self, text):
        for ch in text:
            if ch == " ":
                name = "spc"
            elif ch == "\n":
                name = "ret"
            elif ch == ".":
                name = "dot"
            elif ch == "-":
                name = "minus"
            elif ch == ":":
                name = "shift-semicolon"
            elif ch == "/":
                name = "slash"
            else:
                name = ch
            if "+" in name:
                base = name.split("-", 1)[1]
                self.key("shift", True)
                self.key(base, True)
                self.key(base, False)
                self.key("shift", False)
            else:
                self.key(name, True)
                self.key(name, False)


def serial():
    try:
        return open(SER, "r", errors="replace").read()
    except OSError:
        return ""


def wait_for(text, timeout=30):
    deadline = time.time() + timeout
    while time.time() < deadline:
        if text in serial():
            return True
        time.sleep(0.2)
    return False


def read_ppm(path):
    data = open(path, "rb").read()
    assert data[:2] == b"P6"
    i = 2
    values = []
    while len(values) < 3:
        while data[i:i + 1].isspace():
            i += 1
        j = i
        while not data[j:j + 1].isspace():
            j += 1
        values.append(int(data[i:j]))
        i = j + 1
    w, h = values[0], values[1]
    return w, h, data[i:i + w * h * 3]


def terminal_lit_pixels(q):
    """Count non-background pixels inside the terminal content area."""
    path = "/tmp/mvp-pacman-term.ppm"
    q.cmd("screendump", {"filename": path})
    time.sleep(0.6)
    w, _h, pix = read_ppm(path)
    count = 0
    for y in range(378, 656):
        row = y * w * 3
        for x in range(706, 1254):
            i = row + x * 3
            if (pix[i], pix[i + 1], pix[i + 2]) != (12, 12, 12):
                count += 1
    return count


def port_open(port, timeout=0.5):
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=timeout):
            return True
    except OSError:
        return False


def ensure_repo(port=8000):
    """Start scripts/serve-repo.sh when nothing is listening on the port."""
    if port_open(port):
        return None
    server = subprocess.Popen(
        [os.path.join(ROOT, "scripts", "serve-repo.sh")],
        cwd=ROOT,
        env={**os.environ, "PORT": str(port)},
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    deadline = time.time() + 120
    while time.time() < deadline:
        if port_open(port):
            return server
        if server.poll() is not None:
            return None
        time.sleep(0.5)
    return server


def main():
    if not os.path.exists(IMAGE):
        print("missing image:", IMAGE)
        return 2
    server = ensure_repo()
    if server is None and not port_open(8000):
        print("repo server unavailable; run scripts/serve-repo.sh")
        return 2
    for path in (SER, QMP):
        if os.path.exists(path):
            os.unlink(path)
    qemu = subprocess.Popen(
        [
            "qemu-system-x86_64",
            "-accel", "tcg",
            "-m", "512M",
            "-drive", "format=raw,file=" + IMAGE,
            "-netdev", "user,id=net0",
            "-device", "virtio-net-pci,netdev=net0",
            "-display", "none",
            "-serial", "file:" + SER,
            "-qmp", "unix:" + QMP + ",server,nowait",
            "-no-reboot", "-no-shutdown",
        ],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.STDOUT,
    )
    try:
        check("desktop ready", wait_for("RUST OS: interrupts enabled", 40))
        check("virtio-net detected", wait_for("NET: virtio-net at", 5))
        check("smoltcp up", wait_for("NET: smoltcp up", 5))
        time.sleep(1)
        q = Qmp(QMP)
        q.click(430, 700)
        time.sleep(0.5)

        q.type_text("pacman -sy\n")
        check("repository synced", wait_for("PACMAN: synchronized 2 packages", 40))

        q.type_text("pacman -s firefox\n")
        check("dependency downloaded", wait_for("PACMAN: downloading netbase", 20))
        check("netbase installed", wait_for("PACMAN: installed netbase", 10))
        check("firefox downloaded", wait_for("PACMAN: downloading firefox", 20))
        check("firefox installed", wait_for("PACMAN: installed firefox", 10))
        log = serial()
        netbase_at = log.find("PACMAN: installed netbase")
        firefox_at = log.find("PACMAN: installed firefox")
        check(
            "dependency order",
            netbase_at != -1 and firefox_at != -1 and netbase_at < firefox_at,
            f"netbase@{netbase_at} firefox@{firefox_at}",
        )

        q.type_text("pacman -q\n")
        check("installed database", wait_for("firefox 128.0-1", 10))

        # Terminal output is not mirrored to COM1, so verify the files on screen.
        q.type_text("clear\n")
        time.sleep(0.5)
        base = terminal_lit_pixels(q)
        q.type_text("cat /etc/xdg/mimeapps.list\n")
        time.sleep(0.8)
        mime = terminal_lit_pixels(q)
        check("mime association", mime > base + 1500, f"lit pixels {base} -> {mime}")
        q.type_text("cat /etc/environment\n")
        time.sleep(0.8)
        environment = terminal_lit_pixels(q)
        check(
            "browser env",
            environment > mime + 400,
            f"lit pixels {mime} -> {environment}",
        )
    finally:
        qemu.terminate()
        try:
            qemu.wait(timeout=3)
        except subprocess.TimeoutExpired:
            qemu.kill()
        if server is not None:
            server.terminate()
            try:
                server.wait(timeout=5)
            except subprocess.TimeoutExpired:
                server.kill()

    print()
    if FAILS:
        print("FAILED:", ", ".join(FAILS))
        print("serial log:", SER)
        return 1
    print("all pacman tests passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
