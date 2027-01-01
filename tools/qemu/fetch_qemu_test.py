#!/usr/bin/env python3
"""HTTP client end-to-end tests through QEMU's user network."""

import argparse
from pathlib import Path
import shutil
import socketserver
import subprocess
import sys
import threading
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "misc"))
from conformance import _prepare_x86_disk

from dns_qemu_test import type_command, wait_serial as helper_wait_serial


def wait_serial(path, process, predicate, description, timeout=60):
    deadline = time.monotonic() + timeout
    last_error = None
    while time.monotonic() < deadline:
        try:
            return helper_wait_serial(path, process, predicate, description, 1)
        except OSError as error:
            if error.errno != 61:
                raise
            last_error = error
        except RuntimeError as error:
            last_error = error
        if process.poll() is not None:
            raise RuntimeError(f"QEMU exited before {description}")
        time.sleep(0.1)
    raise last_error or RuntimeError(f"timeout waiting for {description}")


BINARY = bytes((index * 37) % 256 for index in range(300 * 1024))


def fnv(data):
    value = 0x811C9DC5
    for byte in data:
        value = ((value ^ byte) * 0x01000193) & 0xFFFFFFFF
    return value


class Handler(socketserver.BaseRequestHandler):
    def handle(self):
        self.request.settimeout(35)
        request = bytearray()
        while not request.endswith(b"\r\n\r\n"):
            part = self.request.recv(2048)
            if not part:
                return
            request.extend(part)
            if len(request) > 8192:
                return
        self.server.requests.append(bytes(request))
        target = bytes(request).split(b" ", 2)[1].decode("ascii")
        if target == "/binary":
            self.answer(200, BINARY, length=True)
        elif target == "/chunked":
            self.chunked()
        elif target == "/eof":
            self.answer(200, b"eof body\n", length=False)
        elif target == "/utf8":
            self.request.sendall(
                b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\n"
            )
            self.request.sendall(b"A\xc3")
            self.request.sendall(b"\xa4\x01\n")
        elif target == "/small":
            self.answer(200, b"hello from fetch\n")
        elif target == "/redirect":
            self.answer(302, b"", extra=b"Location: /small\r\n")
        elif target == "/redirect-absolute":
            location = f"http://10.0.2.2:{self.server.server_address[1]}/small"
            self.answer(302, b"", extra=f"Location: {location}\r\n".encode())
        elif target == "/loop":
            self.answer(302, b"", extra=b"Location: /loop\r\n")
        elif target == "/404":
            self.answer(404, b"not found\n")
        elif target == "/cut":
            self.answer(200, b"short", length=True, declared=100)
        elif target == "/program":
            self.answer(200, self.server.hello, length=True)
        else:
            self.answer(404, b"not found\n")

    def answer(self, status, body, length=True, declared=None, extra=b""):
        reason = {200: b"OK", 302: b"Found", 404: b"Not Found"}[status]
        header = b"HTTP/1.1 " + str(status).encode() + b" " + reason + b"\r\n"
        if length:
            header += b"Content-Length: " + str(declared or len(body)).encode() + b"\r\n"
        header += extra + b"Connection: close\r\n\r\n"
        self.request.sendall(header + body)

    def chunked(self):
        self.request.sendall(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
        )
        at = 0
        for size in (1, 7, 4096, 8192, 16384, 65536, 200000):
            part = BINARY[at:at + size]
            at += len(part)
            if part:
                self.request.sendall(f"{len(part):X};test=yes\r\n".encode() + part + b"\r\n")
        if at < len(BINARY):
            part = BINARY[at:]
            self.request.sendall(f"{len(part):X}\r\n".encode() + part + b"\r\n")
        self.request.sendall(b"0\r\nX-Trailer: done\r\n\r\n")


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True

    def __init__(self, hello):
        super().__init__(("127.0.0.1", 0), Handler)
        self.hello = hello
        self.requests = []


def type_fetch(process, text):
    # The default German layout needs Shift+dot for ':' and the slash key for '-'.
    for character in text:
        if character == ":":
            process.stdin.write(b"sendkey shift-dot 30\n")
            process.stdin.flush()
            time.sleep(0.04)
        elif character == "-":
            process.stdin.write(b"sendkey slash 30\n")
            process.stdin.flush()
            time.sleep(0.04)
        elif character in "yz":
            type_command(process, "z" if character == "y" else "y")
        else:
            type_command(process, character)


def command(process, serial, text, timeout=45):
    start = serial.stat().st_size if serial.exists() else 0
    type_fetch(process, text + "\n")
    data = wait_serial(
        serial,
        process,
        lambda data: data[start:].count(b"msh> ") >= 1,
        f"the prompt after {text}",
        timeout,
    )
    output = data[start:]
    print(output.decode("utf-8", "replace"), flush=True)
    return output


def expect(output, text):
    if text.encode() not in output:
        raise RuntimeError(f"missing {text!r} in {output!r}")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--disk", required=True)
    parser.add_argument("--kernel", required=True)
    parser.add_argument("--program", required=True)
    parser.add_argument("--hello", default="programs/hello/target/x86_64-unknown-none/release/hello")
    parser.add_argument("--worker", default="programs/worker/target/x86_64-unknown-none/release/worker")
    parser.add_argument("--mcopy", required=True)
    parser.add_argument("--qemu", default="qemu-system-x86_64")
    parser.add_argument("--run-dir", default="target/fetch-qemu")
    parser.add_argument("--real", action="store_true")
    parser.add_argument("--artifacts", type=Path)
    args = parser.parse_args()
    root = Path.cwd()
    run_dir = root / args.run_dir
    run_dir.mkdir(parents=True, exist_ok=True)
    disk = _prepare_x86_disk(args.disk, args.kernel, run_dir, "fetch-test",
                             "disk.img", args.mcopy)
    for program, destination in ((args.program, "/bin/fetch"), (args.worker, "/bin/worker")):
        subprocess.run(
            [args.mcopy, "-o", "-i", f"{disk}@@1048576", program, f"::{destination}"],
            check=True,
        )
    server = Server(Path(args.hello).read_bytes())
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    port = server.server_address[1]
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
    failed = True
    try:
        wait_serial(serial, process, lambda data: b"DHCP: lease acquired" in data,
                    "the network address", 90)
        wait_serial(serial, process, lambda data: b"K> " in data, "the boot shell", 30)
        type_command(process, "msh\n")
        wait_serial(serial, process, lambda data: b"msh> " in data, "the shell", 30)
        time.sleep(1)
        base = f"http://10.0.2.2:{port}"
        output = command(process, serial, f"/bin/fetch {base}/small")
        expect(output, "hello from fetch")
        output = command(process, serial, f"/bin/fetch {base}/utf8")
        if b"A\xc3\xa4?" not in output:
            raise RuntimeError(f"UTF-8/control sanitizing failed: {output!r}")
        for name, path in (("binary", "/binary"), ("chunked", "/chunked"), ("eof", "/eof")):
            output = command(process, serial, f"/bin/fetch {base}{path} /tmp/{name}", 90)
            expect(output, "307200 bytes" if name != "eof" else "9 bytes")
            expect(output, "KB/s")
            if name != "eof":
                verified = command(
                    process, serial,
                    f"/bin/worker verify /tmp/{name} {len(BINARY)} {fnv(BINARY)}", 90,
                )
                expect(verified, "verify-ok")
        output = command(process, serial, f"/bin/fetch {base}/redirect /tmp/redirect")
        expect(output, "17 bytes")
        output = command(process, serial, "cat /tmp/redirect")
        expect(output, "hello from fetch")
        output = command(process, serial, f"/bin/fetch {base}/redirect-absolute /tmp/absolute")
        expect(output, "17 bytes")
        output = command(process, serial, f"/bin/fetch {base}/loop")
        expect(output, "too many redirects")
        output = command(process, serial, f"/bin/fetch {base}/404 /tmp/not-found")
        expect(output, "404 Not Found")
        output = command(process, serial, "cat /tmp/not-found")
        expect(output, "Could not read file")
        command(process, serial, f"/bin/fetch {base}/small /tmp/keep")
        output = command(process, serial, f"/bin/fetch {base}/cut /tmp/keep")
        expect(output, "connection ended too early")
        output = command(process, serial, "cat /tmp/keep")
        expect(output, "hello from fetch")
        output = command(process, serial, f"/bin/fetch {base}/program /tmp/hello", 90)
        expect(output, "KB/s")
        output = command(process, serial, "/tmp/hello")
        expect(output, "Hello from MantOS!")
        if server.requests:
            request = server.requests[0]
            for header in (b"Host:", b"User-Agent: MantOS", b"Accept: */*", b"Connection: close"):
                if header not in request:
                    raise RuntimeError(f"missing request header {header!r}")
        print("ALL LOCAL FETCH QEMU CASES PASSED", flush=True)
        if args.real:
            output = command(process, serial, "/bin/fetch http://example.com/", 60)
            expect(output, "Example Domain")
            print("REAL EXAMPLE.COM OUTPUT ABOVE", flush=True)
        print("ALL FETCH QEMU CASES PASSED", flush=True)
        failed = False
    finally:
        if failed and args.artifacts:
            args.artifacts.mkdir(parents=True, exist_ok=True)
            try:
                process.stdin.write(f"screendump {args.artifacts / 'http.ppm'}\n".encode())
                process.stdin.flush()
                time.sleep(1)
                shutil.copy(serial, args.artifacts / "serial.log")
            except (OSError, ValueError):
                pass
        process.terminate()
        try:
            process.wait(5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()
        server.shutdown()
        server.server_close()
        thread.join(2)
        error = process.stderr.read().decode("utf-8", "replace")
        if error:
            print(error, file=sys.stderr)


if __name__ == "__main__":
    main()
