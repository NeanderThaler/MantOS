#!/usr/bin/env python3
"""TCP active-open tests through QEMU's user network."""

import argparse
from pathlib import Path
import re
import shutil
import socket
import subprocess
import sys
import threading
import time

from kernel_set import DiskSets
from conformance import _install_stage1, _install_stage2

from dns_qemu_test import type_command, wait_serial


FNV_OFFSET = 0x811C9DC5
FNV_PRIME = 0x01000193


def fnv(data, value=FNV_OFFSET):
    for byte in data:
        value = ((value ^ byte) * FNV_PRIME) & 0xFFFFFFFF
    return value


class EchoServer:
    def __init__(self):
        self.listener = socket.socket()
        self.listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.listener.bind(("127.0.0.1", 0))
        self.listener.listen(64)
        self.port = self.listener.getsockname()[1]
        self.stop = threading.Event()
        self.thread = threading.Thread(target=self.accept_loop, daemon=True)
        self.handlers = []
        self.checksums = []
        self.error = None

    def start(self):
        self.thread.start()

    def accept_loop(self):
        try:
            self.listener.settimeout(0.2)
            while not self.stop.is_set():
                try:
                    connection, _ = self.listener.accept()
                except socket.timeout:
                    continue
                except OSError:
                    break
                handler = threading.Thread(target=self.handle, args=(connection,), daemon=True)
                self.handlers.append(handler)
                handler.start()
        except Exception as error:
            self.error = error
        finally:
            self.listener.close()

    def handle(self, connection):
        counted = False
        received = 0
        value = FNV_OFFSET
        try:
            connection.settimeout(30)
            first = connection.recv(1)
            if not first:
                return
            if first == b"h":
                line = bytearray(first)
                while not line.endswith(b"\n"):
                    part = connection.recv(2048)
                    if not part:
                        break
                    line.extend(part)
                connection.sendall(line)
                return
            counted = True
            pending = first
            while True:
                if pending:
                    connection.sendall(pending)
                    received += len(pending)
                    value = fnv(pending, value)
                pending = connection.recv(65536)
                if not pending:
                    break
            self.checksums.append((received, value))
        except (OSError, socket.timeout):
            if counted:
                self.checksums.append((received, value))
        finally:
            connection.close()

    def close(self):
        self.stop.set()
        self.thread.join(2)
        for handler in self.handlers:
            handler.join(2)
        if self.error:
            raise self.error


def run_worker(process, serial, host, port, expected, count=None, timeout=40):
    start = serial.stat().st_size if serial.exists() else 0
    command = f"/bin/worker connect {host} {port}"
    if count is not None:
        command += f" {count}"
    type_command(process, command + "\n")
    data = wait_serial(
        serial,
        process,
        lambda data: data[start:].count(b"msh> ") >= 1,
        f"the prompt after worker connect {port}",
        timeout,
    )
    output = data[start:]
    print(output.decode("utf-8", "replace"), flush=True)
    if expected not in output:
        raise RuntimeError(f"worker connect {port}: missing {expected!r}")
    return output


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--disk", required=True)
    parser.add_argument("--kernel", required=True)
    parser.add_argument("--program", required=True)
    parser.add_argument("--mcopy", required=True)
    parser.add_argument("--qemu", default="qemu-system-x86_64")
    parser.add_argument("--run-dir", default="target/tcp-connect-qemu")
    args = parser.parse_args()
    root = Path.cwd()
    run_dir = root / args.run_dir
    run_dir.mkdir(parents=True, exist_ok=True)
    disk = run_dir / "disk.img"
    shutil.copyfile(args.disk, disk)
    if not Path(args.kernel).stat().st_size:
        raise ValueError("invalid kernel size")
    sets = DiskSets(disk, args.mcopy)
    _install_stage1(disk, run_dir)
    _install_stage2(run_dir, sets)
    sets.install(args.kernel, "tcp-test")
    subprocess.run(
        [args.mcopy, "-o", "-i", f"{disk}@@1048576", args.program, "::/bin/worker"],
        check=True,
    )

    server = EchoServer()
    server.start()
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        closed_port = probe.getsockname()[1]
    serial = run_dir / "serial.log"
    if serial.exists():
        serial.unlink()
    process = subprocess.Popen(
        [
            args.qemu,
            "-display", "none",
            "-monitor", "stdio",
            "-no-shutdown",
            "-serial", f"file:{serial}",
            "-drive", f"file={disk},format=raw,snapshot=on",
            "-netdev", "user,id=net0",
            "-device", "e1000,netdev=net0",
        ],
        stdin=subprocess.PIPE,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
    )
    try:
        wait_serial(serial, process, lambda data: b"DHCP: lease acquired" in data,
                    "the network address", 90)
        wait_serial(serial, process, lambda data: b"K> " in data, "the boot shell", 30)
        type_command(process, "msh\n")
        wait_serial(serial, process, lambda data: b"msh> " in data, "the shell", 30)
        time.sleep(1)

        started = time.monotonic()
        output = run_worker(process, serial, "10.0.2.2", server.port, b"match=yes", 100 * 1024, 120)
        elapsed = time.monotonic() - started
        print(f"100 KB elapsed={elapsed:.3f}s speed={100 / elapsed:.2f} KiB/s each way")
        send_checksum = int(re.search(rb"send-checksum=(\d+)", output).group(1))
        deadline = time.monotonic() + 10
        while not server.checksums and time.monotonic() < deadline:
            time.sleep(0.1)
        if not server.checksums:
            raise RuntimeError("the host server did not finish the 100 KB echo")
        received, host_checksum = server.checksums[-1]
        print(f"HOST received={received} checksum={host_checksum}")
        if received != 100 * 1024 or host_checksum != send_checksum:
            raise RuntimeError("host and guest checksums differ")
        print("100 KB ECHO PASSED")

        run_worker(process, serial, "10.0.2.2", closed_port, b"connect: connection refused")
        print("REFUSED PASSED")
        run_worker(process, serial, "192.0.2.1", 80, b"connect: connection timed out", timeout=40)
        print("TIMEOUT PASSED")

        for number in range(50):
            run_worker(process, serial, "10.0.2.2", server.port, b"hello from worker", timeout=20)
        print("50 SEQUENTIAL CONNECTIONS PASSED")
        print("ALL TCP CONNECT QEMU CASES PASSED")
    finally:
        process.terminate()
        try:
            process.wait(5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()
        server.close()
        error = process.stderr.read().decode("utf-8", "replace")
        if error:
            print(error, file=sys.stderr)


if __name__ == "__main__":
    main()
