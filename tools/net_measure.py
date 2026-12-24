#!/usr/bin/env python3
"""Measure the current network path in QEMU without changing the guest stack."""

import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import re
import socket
import subprocess
import sys
import threading
import time

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
from conformance import PROMPT, _prepare_x86_disk, _stop_process, _wait_serial

PASSWORD = b"measure-password"
KEYS = {"/": "shift-7", " ": "spc", "\n": "ret", ".": "dot", ":": "shift-dot"}


def monitor(process, command):
    process.stdin.write(command.encode("ascii") + b"\n")
    process.stdin.flush()


def type_text(process, text):
    for character in text:
        monitor(process, "sendkey " + KEYS.get(character, character) + " 30")
        time.sleep(0.035)


def wait_serial(path, process, predicate, description, timeout=60):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            data = _wait_serial(path, process, deadline, predicate, description)
            return data
        except OSError:
            if process.poll() is not None:
                raise RuntimeError(f"QEMU exited while waiting for {description}")
            time.sleep(0.05)
    raise RuntimeError(f"timeout waiting for {description}")


def command(process, serial, text, timeout=60):
    start = serial.stat().st_size if serial.exists() else 0
    type_text(process, text + "\n")
    data = wait_serial(serial, process, lambda value: value[start:].count(b"msh> ") >= 1,
                       f"prompt after {text}", timeout)
    print(data[start:].decode("utf-8", "replace"), flush=True)
    return data[start:]


def read_until(client, needle, timeout=15):
    client.settimeout(timeout)
    data = b""
    while needle not in data:
        part = client.recv(4096)
        if not part:
            raise RuntimeError(f"connection ended before {needle!r}: {data!r}")
        data += part
    return data


def telnet(port):
    client = socket.create_connection(("127.0.0.1", port), 5)
    read_until(client, b"Password: ")
    client.sendall(PASSWORD + b"\r\n")
    read_until(client, b"msh> ")
    return client


def http(port, method, path, body=None):
    started = time.monotonic()
    with socket.create_connection(("127.0.0.1", port), 5) as client:
        client.settimeout(45)
        token = base64.b64encode(b"mantos:" + PASSWORD)
        header = (f"{method} {path} HTTP/1.1\r\nHost: mantos\r\n"
                  f"Authorization: Basic {token.decode()}\r\n").encode()
        if body is not None:
            header += f"Content-Length: {len(body)}\r\n".encode()
        client.sendall(header + b"\r\n" + (body or b""))
        response = b""
        while True:
            part = client.recv(65536)
            if not part:
                break
            response += part
    elapsed = time.monotonic() - started
    print(f"HTTP {method} {path}: {elapsed:.6f}s {len(response)} bytes {response[:80]!r}", flush=True)
    if not response.startswith(b"HTTP/1.1 2"):
        raise RuntimeError(f"{method} {path}: {response[:200]!r}")
    return elapsed, len(response)


class DnsServer:
    def __init__(self):
        self.socket = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.socket.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.socket.bind(("0.0.0.0", 53))
        self.socket.settimeout(0.2)
        self.running = True
        self.thread = threading.Thread(target=self.run, daemon=True)
        self.thread.start()

    def run(self):
        while self.running:
            try:
                query, peer = self.socket.recvfrom(2048)
            except socket.timeout:
                continue
            except OSError:
                return
            if len(query) < 12:
                continue
            answer = bytearray(query)
            answer[2:4] = b"\x81\x80"
            answer[6:8] = b"\x00\x01"
            answer += b"\xc0\x0c\x00\x01\x00\x01\x00\x00\x00\x3c\x00\x04\x0a\x00\x02\x02"
            self.socket.sendto(answer, peer)

    def close(self):
        self.running = False
        self.socket.close()
        self.thread.join(1)


def free_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def mcopy(disk, source, destination):
    subprocess.run(["mcopy", "-o", "-i", f"{disk}@@1048576", str(source), destination], check=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--disk", required=True, type=Path)
    parser.add_argument("--kernel", required=True, type=Path)
    parser.add_argument("--qemu", default="qemu-system-x86_64")
    parser.add_argument("--mcopy", default="mcopy")
    parser.add_argument("--run-dir", type=Path, default=Path("target/net-measure"))
    parser.add_argument("--kernel-network", action="store_true")
    args = parser.parse_args()
    args.run_dir.mkdir(parents=True, exist_ok=True)
    serial = args.run_dir / "serial.log"
    if serial.exists():
        serial.unlink()
    disk = _prepare_x86_disk(args.disk, args.kernel, args.run_dir, "net-measure", "disk.img", args.mcopy)
    for folder in ("::/MantOS", "::/MantOS/conf"):
        subprocess.run(["mmd", "-D", "s", "-i", f"{disk}@@1048576", folder],
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    salt = os.urandom(16)
    digest = hashlib.pbkdf2_hmac("sha256", PASSWORD, salt, 20000)
    password = args.run_dir / "password.yml"
    password.write_text("algorithm: pbkdf2-sha256\niterations: 20000\n"
                        f"salt: {salt.hex()}\nhash: {digest.hex()}\n")
    network = args.run_dir / "network.yml"
    network.write_text("address: dhcp\nfallback: 10.0.2.15/24\ngateway: 10.0.2.2\n"
                       "dns: 10.0.2.2\ntime: none\n")
    payload = bytes((index * 37) & 255 for index in range(1024 * 1024))
    payload_file = args.run_dir / "payload.bin"
    payload_file.write_bytes(payload)
    mcopy(disk, password, "::/MantOS/conf/password.yml")
    mcopy(disk, network, "::/MantOS/conf/network.yml")
    if args.kernel_network:
        modules = args.run_dir / "modules.yml"
        modules.write_text("modules:\n")
        mcopy(disk, modules, "::/MantOS/conf/modules.yml")
    mcopy(disk, payload_file, "::/measure.bin")
    web_port, file_port, telnet_port = free_port(), free_port(), free_port()
    dns = None
    forwarding = (f"hostfwd=tcp:127.0.0.1:{web_port}-:80,"
                  f"hostfwd=tcp:127.0.0.1:{file_port}-:8080,"
                  f"hostfwd=tcp:127.0.0.1:{telnet_port}-:23")
    process = subprocess.Popen([
        args.qemu, "-display", "none", "-monitor", "stdio", "-no-shutdown", "-rtc", "base=utc",
        "-serial", f"file:{serial}", "-drive", f"file={disk},format=raw,snapshot=on",
        "-netdev", f"user,id=net0,restrict=on,{forwarding}", "-device", "e1000,netdev=net0",
    ], stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    results = {}
    try:
        wait_serial(serial, process, lambda data: b"DHCP: lease acquired" in data, "DHCP", 90)
        wait_serial(serial, process, lambda data: b"K> " in data, "boot shell", 30)
        type_text(process, "msh\n")
        wait_serial(serial, process, lambda data: b"msh> " in data, "program shell", 30)
        command(process, serial, "mkdir /tmp")
        command(process, serial, "spawn /bin/fileserver")
        time.sleep(1)
        results["file-down"], results["file-down-bytes"] = http(file_port, "GET", "/measure.bin")
        try:
            results["file-up"], results["file-up-bytes"] = http(file_port, "PUT", "/tmp/measure-up.bin", payload)
        except Exception:
            command(process, serial, "module")
            command(process, serial, "ps")
            diagnostic = telnet(telnet_port)
            diagnostic.sendall(b"log\r\n")
            print(read_until(diagnostic, b"msh> ").decode("utf-8", "replace"), flush=True)
            diagnostic.close()
            raise
        results["web"], results["web-bytes"] = http(web_port, "GET", "/")
        client = telnet(telnet_port)
        client.sendall(b"top\r\n")
        first = read_until(client, b"top> ")
        time.sleep(3)
        client.sendall(b"refresh\r\n")
        second = read_until(client, b"top> ")
        matches = re.findall(rb"CPU: (\d+)%", first + second)
        if len(matches) < 2:
            raise RuntimeError(f"could not read CPU from top: {first + second!r}")
        results["cpu-before"] = int(matches[-2])
        results["cpu-after"] = int(matches[-1])
        client.sendall(b"quit\r\n")
        client.close()
        print(json.dumps(results, sort_keys=True))
    finally:
        _stop_process(process)
        process.stdin.close()
        if dns is not None:
            dns.close()


if __name__ == "__main__":
    main()
