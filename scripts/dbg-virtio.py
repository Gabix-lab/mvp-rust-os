import json
import os
import socket
import subprocess
import time

SER = "/tmp/dbg-serial.log"
QMP = "/tmp/dbg-qmp.sock"
ERR = "/tmp/dbg-qemu.err"
for path in (SER, QMP, ERR):
    if os.path.exists(path):
        os.unlink(path)

err = open(ERR, "wb")
qemu = subprocess.Popen(
    [
        "qemu-system-x86_64",
        "-accel", "tcg",
        "-m", "512M",
        "-drive", "format=raw,file=" + os.path.expanduser("~/mvp-rust-os-builder/tmp/mvp_os-bios.img"),
        "-netdev", "user,id=net0",
        "-device", "virtio-net-pci,netdev=net0",
        "-display", "none",
        "-serial", "file:" + SER,
        "-qmp", "unix:" + QMP + ",server,nowait",
        "-object", "filter-dump,id=dump,netdev=net0,file=/tmp/net.pcap",
        "-no-reboot", "-no-shutdown",
    ],
    stdout=err,
    stderr=err,
)

s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
for _ in range(200):
    try:
        s.connect(QMP)
        break
    except OSError:
        time.sleep(0.05)
s.settimeout(10)
buf = b""


def read():
    global buf
    while b"\n" not in buf:
        buf += s.recv(65536)
    line, buf = buf.split(b"\n", 1)
    return json.loads(line)


def cmd(name, args=None):
    message = {"execute": name}
    if args:
        message["arguments"] = args
    s.sendall(json.dumps(message).encode() + b"\n")
    while True:
        r = read()
        if "return" in r:
            return r["return"]
        if "error" in r:
            raise RuntimeError(r["error"])


read()
cmd("qmp_capabilities")
time.sleep(6)


def serial():
    return open(SER, "r", errors="replace").read()


print("boot logs:", [l for l in serial().splitlines() if "NET:" in l])


def key(name, down):
    cmd("input-send-event", {"events": [{"type": "key", "data": {"down": down, "key": {"type": "qcode", "data": name}}}]})
    time.sleep(0.03)


def click(x, y):
    ax = round(x * 32767 / 1279)
    ay = round(y * 32767 / 719)
    cmd("input-send-event", {"events": [
        {"type": "abs", "data": {"axis": "x", "value": ax}},
        {"type": "abs", "data": {"axis": "y", "value": ay}},
    ]})
    time.sleep(0.1)
    cmd("input-send-event", {"events": [{"type": "btn", "data": {"down": True, "button": "left"}}]})
    time.sleep(0.1)
    cmd("input-send-event", {"events": [{"type": "btn", "data": {"down": False, "button": "left"}}]})
    time.sleep(0.2)


click(564, 702)
time.sleep(0.5)
for ch in "ping 10.0.2.2":
    key("spc" if ch == " " else ("dot" if ch == "." else ch), True)
    key("spc" if ch == " " else ("dot" if ch == "." else ch), False)
key("ret", True)
key("ret", False)
time.sleep(5)

print("serial net logs:")
print("\n".join(l for l in serial().splitlines() if "NET:" in l or "PING" in l))
print("pci devices:")
try:
    info = cmd("x-query-virtio")
    print(json.dumps(info, indent=1)[:2000])
    path = info[0]["path"]
    print("status:", json.dumps(cmd("x-query-virtio-status", {"path": path}), indent=1)[:2500])
    for queue in range(3):
        try:
            print("queue", queue, json.dumps(cmd("x-query-virtio-queue-status", {"path": path, "queue": queue}), indent=1)[:2000])
        except Exception as exc:
            print("queue", queue, exc)
except Exception as exc:
    print("x-query-virtio:", exc)
qemu.terminate()
try:
    qemu.wait(timeout=3)
except subprocess.TimeoutExpired:
    qemu.kill()
err.close()
print("qemu stderr:")
print(open(ERR, "r", errors="replace").read()[:4000])
