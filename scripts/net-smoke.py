#!/usr/bin/env python3
"""Boot the OS under QEMU with virtio-net and smoke-test the network stack.

The script talks to QEMU over QMP, types commands into the focused terminal and
checks the COM1 log for expected output. Run it after scripts/build.sh:

    python3 scripts/net-smoke.py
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
SER = "/tmp/mvp-net-serial.log"
QMP = "/tmp/mvp-net-qmp.sock"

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


def main():
    if not os.path.exists(IMAGE):
        print("missing image:", IMAGE)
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
        check("virtio-net detected", wait_for("NET: virtio-net at", 30))
        check("smoltcp up", wait_for("NET: smoltcp up", 10))
        check("desktop ready", wait_for("RUST OS: interrupts enabled", 10))
        time.sleep(1)
        q = Qmp(QMP)
        q.click(430, 700)
        time.sleep(0.5)
        q.type_text("ping 10.0.2.2\n")
        check("ping reply", wait_for("PING: reply from 10.0.2.2", 20))
        check("ping summary", wait_for("PING: done 4 sent, 4 received", 10))
    finally:
        qemu.terminate()
        try:
            qemu.wait(timeout=3)
        except subprocess.TimeoutExpired:
            qemu.kill()

    print()
    if FAILS:
        print("FAILED:", ", ".join(FAILS))
        return 1
    print("all network smoke tests passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
