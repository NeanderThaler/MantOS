#!/usr/bin/env python3
"""Focused host checks for fetch HTTP and verified HTTPS; never starts QEMU."""

import argparse
import os
from pathlib import Path
import shutil
import socketserver
import ssl
import subprocess
import tempfile
import threading
import time

from certificates import make_certificates

FETCH = Path(__file__).resolve().parents[1]
NIGHTLY = "nightly-2026-12-01"


def cargo() -> str:
    configured = os.environ.get("CARGO")
    if configured:
        return configured
    return shutil.which("cargo") or str(Path.home() / ".cargo/bin/cargo")


def build(target: Path) -> None:
    environment = os.environ.copy()
    environment["CARGO_TARGET_DIR"] = str(target)
    subprocess.run(
        [cargo(), f"+{NIGHTLY}", "test", "--locked"],
        cwd=FETCH,
        env=environment,
        check=True,
    )
    subprocess.run(
        [cargo(), f"+{NIGHTLY}", "build", "--release", "--locked"],
        cwd=FETCH,
        env=environment,
        check=True,
    )


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True

    def __init__(self, address, handler, tls_context=None, redirect=None):
        self.tls_context = tls_context
        self.redirect = redirect
        super().__init__(address, handler)


class Handler(socketserver.BaseRequestHandler):
    def handle(self):
        connection = self.request
        if self.server.tls_context is not None:
            try:
                connection = self.server.tls_context.wrap_socket(connection, server_side=True)
            except (OSError, ssl.SSLError):
                return
        with connection:
            connection.settimeout(15)
            request = b""
            while b"\r\n\r\n" not in request:
                part = connection.recv(4096)
                if not part:
                    return
                request += part
                if len(request) > 8192:
                    return
            path = request.split(b" ", 2)[1].decode("ascii")
            if path in ("/redirect", "/redirect-http"):
                self.send(
                    connection,
                    b"HTTP/1.1 302 Found\r\nLocation: "
                    + self.server.redirect.encode()
                    + b"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
            elif path == "/truncated":
                self.send(connection, b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nshort")
            elif path == "/until-end":
                body = b"secure-until-end" if self.server.tls_context else b"plain-until-end"
                connection.sendall(
                    b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n" + body
                )
                return
            elif path == "/chunked":
                body = b"secure-chunked" if self.server.tls_context else b"plain-chunked"
                self.send(
                    connection,
                    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
                    + format(len(body), "x").encode()
                    + b"\r\n"
                    + body
                    + b"\r\n0\r\n\r\n",
                )
            else:
                body = b"secure" if self.server.tls_context else b"plain"
                self.send(
                    connection,
                    b"HTTP/1.1 200 OK\r\nContent-Length: "
                    + str(len(body)).encode()
                    + b"\r\nConnection: close\r\n\r\n"
                    + body,
                )

    @staticmethod
    def send(connection, response):
        connection.sendall(response)
        if isinstance(connection, ssl.SSLSocket):
            try:
                connection.unwrap()
            except (OSError, ssl.SSLError):
                pass


def start_server(tls_context=None, redirect="", host="127.0.0.1"):
    server = Server((host, 0), Handler, tls_context, redirect)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    return server, thread


def invoke(binary: Path, url: str, environment: dict, *extra: str):
    return subprocess.run(
        [str(binary), url, *extra],
        env=environment,
        capture_output=True,
        timeout=30,
    )


def require(result, status: int, stdout: bytes = None, error: bytes = None):
    if result.returncode != status:
        raise RuntimeError(
            f"unexpected status {result.returncode}: stdout={result.stdout!r}, stderr={result.stderr!r}"
        )
    if stdout is not None and result.stdout != stdout:
        raise RuntimeError(f"unexpected stdout: {result.stdout!r}")
    if error is not None and error not in result.stderr:
        raise RuntimeError(f"missing error {error!r}: {result.stderr!r}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--skip-build", action="store_true")
    args = parser.parse_args()
    target = Path(
        os.environ.get("MANTOS_FETCH_HOST_TARGET", str(FETCH / "target/host"))
    ).resolve()
    if not args.skip_build:
        build(target)
    binary = target / "release/fetch"

    temporary = Path(tempfile.mkdtemp(prefix="mantos-fetch-certs-"))
    root, cert, key = make_certificates(temporary)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.minimum_version = ssl.TLSVersion.TLSv1_3
    context.load_cert_chain(cert, key)
    http, http_thread = start_server()
    tls, tls_thread = start_server(context, host="0.0.0.0")
    http.redirect = f"https://127.0.0.1:{tls.server_address[1]}/chunked"
    tls.redirect = f"http://127.0.0.1:{http.server_address[1]}/plain"
    environment = os.environ.copy()
    environment["MANTOS_FETCH_ROOT_STORE"] = str(root)
    environment["MANTOS_FETCH_NOW"] = str(int(time.time()))
    output = target / "fetch-test-output.bin"
    output.parent.mkdir(parents=True, exist_ok=True)
    try:
        http_port = http.server_address[1]
        tls_port = tls.server_address[1]
        require(invoke(binary, f"http://127.0.0.1:{http_port}/plain", environment), 0, b"plain")
        require(invoke(binary, f"http://127.0.0.1:{http_port}/chunked", environment), 0, b"plain-chunked")
        require(invoke(binary, f"https://127.0.0.1:{tls_port}/content", environment), 0, b"secure")
        require(invoke(binary, f"https://127.0.0.1:{tls_port}/until-end", environment), 0, b"secure-until-end")
        require(
            invoke(binary, f"https://127.0.0.2:{tls_port}/content", environment),
            1,
            error=b"certificate",
        )
        pem_root = target / "fetch-test-root.pem"
        pem_root.write_text(ssl.DER_cert_to_PEM_cert(root.read_bytes()))
        pem_environment = environment.copy()
        pem_environment["MANTOS_FETCH_ROOT_STORE"] = str(pem_root)
        require(invoke(binary, f"https://127.0.0.1:{tls_port}/content", pem_environment), 0, b"secure")
        require(invoke(binary, f"http://127.0.0.1:{http_port}/redirect", environment), 0, b"secure-chunked")
        require(invoke(binary, f"https://127.0.0.1:{tls_port}/redirect-http", environment), 1, error=b"refusing HTTPS to HTTP redirect")

        without_tls_config = environment.copy()
        del without_tls_config["MANTOS_FETCH_ROOT_STORE"]
        del without_tls_config["MANTOS_FETCH_NOW"]
        require(invoke(binary, f"http://127.0.0.1:{http_port}/plain", without_tls_config), 0, b"plain")
        without_root = environment.copy()
        del without_root["MANTOS_FETCH_ROOT_STORE"]
        # Without the test override, the embedded Mozilla roots must not trust
        # this throwaway CA; this also checks the production default is used.
        require(
            invoke(binary, f"https://127.0.0.1:{tls_port}/content", without_root),
            1,
            error=b"certificate",
        )
        without_time = environment.copy()
        del without_time["MANTOS_FETCH_NOW"]
        require(
            invoke(binary, f"https://127.0.0.1:{tls_port}/content", without_time),
            1,
            error=b"UTC time",
        )

        output.write_bytes(b"original")
        require(invoke(binary, f"http://127.0.0.1:{http_port}/truncated", environment, str(output)), 1)
        if output.read_bytes() != b"original":
            raise RuntimeError("a truncated download replaced the existing file")
        print("fetch host HTTP/HTTPS checks passed")
    finally:
        http.shutdown()
        tls.shutdown()
        http.server_close()
        tls.server_close()
        http_thread.join(5)
        tls_thread.join(5)
        shutil.rmtree(temporary)


if __name__ == "__main__":
    main()
