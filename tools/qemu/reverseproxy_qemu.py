#!/usr/bin/env python3
"""Verify the MantOS TLS reverse proxy through QEMU user networking."""

import argparse
import socket
import ssl
import subprocess
import tempfile
import time
from pathlib import Path

import sys
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "misc"))
from conformance import _prepare_x86_disk, _stop_process
from dns_qemu_test import wait_serial
from fetch_qemu_test import type_fetch


def free_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def make_certificate(directory):
    certificate = directory / "cert.pem"
    key = directory / "key.pem"
    subprocess.run(
        [
            "openssl", "req", "-x509", "-newkey", "ec",
            "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes", "-days", "1",
            "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost",
            "-keyout", str(key), "-out", str(certificate),
        ],
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    return certificate, key


def mcopy(disk, source, destination, mcopy):
    subprocess.run(
        [mcopy, "-o", "-i", f"{disk}@@1048576", str(source), destination],
        check=True,
    )


def https_get(port, certificate, hostname="localhost"):
    context = ssl.create_default_context(cafile=str(certificate))
    with socket.create_connection(("127.0.0.1", port), timeout=5) as connection:
        connection.settimeout(15)
        with context.wrap_socket(connection, server_hostname=hostname) as tls:
            tls.sendall(
                b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
            )
            response = bytearray()
            while True:
                part = tls.recv(4096)
                if not part:
                    break
                response.extend(part)
                if len(response) > 1024 * 1024:
                    raise RuntimeError("response exceeds the test limit")
    return bytes(response)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--disk", required=True)
    parser.add_argument("--kernel", required=True)
    parser.add_argument("--mcopy", required=True)
    parser.add_argument("--qemu", default="qemu-system-x86_64")
    parser.add_argument("--run-dir", default="target/reverseproxy-qemu")
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[2]
    run_dir = Path(args.run_dir)
    run_dir.mkdir(parents=True, exist_ok=True)
    disk = _prepare_x86_disk(
        args.disk, args.kernel, run_dir, "reverseproxy-test", "disk.img", args.mcopy
    )
    proxy = root / "programs/reverseproxy/target/x86_64-unknown-none/release/reverseproxy"
    webserver = root / "programs/webserver/target/x86_64-unknown-none/release/webserver"
    mcopy(disk, proxy, "::/bin/reverseproxy", args.mcopy)
    mcopy(disk, webserver, "::/bin/webserver", args.mcopy)
    with tempfile.TemporaryDirectory(prefix="reverseproxy-qemu-") as temporary:
        certificate, key = make_certificate(Path(temporary))
        mcopy(disk, certificate, "::/MantOS/conf/cert.pem", args.mcopy)
        mcopy(disk, key, "::/MantOS/conf/key.pem", args.mcopy)
        port = free_port()
        serial = run_dir / "serial.log"
        serial.unlink(missing_ok=True)
        process = subprocess.Popen(
            [
                args.qemu, "-display", "none", "-monitor", "stdio", "-no-shutdown",
                "-rtc", "base=utc", "-cpu", "qemu64,+rdrand",
                "-serial", f"file:{serial}", "-drive", f"file={disk},format=raw,snapshot=on",
                "-netdev", f"user,id=net0,restrict=on,hostfwd=tcp:127.0.0.1:{port}-:443",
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
            type_fetch(process, "msh\n")
            wait_serial(serial, process, lambda data: b"msh> " in data, "the shell", 30)
            start = serial.stat().st_size
            type_fetch(process, "spawn /bin/reverseproxy --upstream 10.0.2.15:80\n")
            wait_serial(
                serial, process,
                lambda data: data[start:].count(b"msh> ") >= 1,
                "the proxy spawn command", 30,
            )
            deadline = time.monotonic() + 60
            response = None
            last_error = None
            while time.monotonic() < deadline:
                try:
                    response = https_get(port, certificate)
                    break
                except (OSError, ssl.SSLError) as error:
                    last_error = error
                    time.sleep(0.25)
            if response is None:
                raise RuntimeError(f"TLS proxy did not answer: {last_error}")
            if not response.startswith(b"HTTP/1.1 200 OK"):
                raise RuntimeError(f"unexpected response: {response[:500]!r}")
            try:
                https_get(port, certificate, "wrong.example")
            except ssl.SSLCertVerificationError:
                pass
            else:
                raise RuntimeError("wrong hostname was accepted")
            print("REVERSEPROXY QEMU HTTPS AND HOSTNAME CHECKS PASSED")
        finally:
            _stop_process(process)
            if process.stdin:
                process.stdin.close()
            error = process.stderr.read().decode("utf-8", "replace")
            if error:
                print(error)


if __name__ == "__main__":
    main()
