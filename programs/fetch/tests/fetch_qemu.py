#!/usr/bin/env python3
"""Run one disposable PC VM and verify fetch HTTPS and HTTP downloads."""

import argparse
from datetime import datetime, timezone
import importlib.util
import json
import os
from pathlib import Path
import shutil
import socket
import ssl
import subprocess
import sys
import threading
import time
import traceback

from certificates import make_certificates

HTTPS_BODY = b"fetch-https-ok\n"
HTTP_BODY = b"fetch-http-ok\n"
PARTITION = 1048576
NIGHTLY = "nightly-2026-12-01"


def cargo() -> str:
    configured = os.environ.get("CARGO")
    if configured:
        return configured
    return shutil.which("cargo") or str(Path.home() / ".cargo/bin/cargo")


def load_prepare(repo: Path):
    sys.dont_write_bytecode = True
    sys.path.insert(0, str(repo / "tools"))
    spec = importlib.util.spec_from_file_location(
        "fetch_qemu_conformance", repo / "tools/misc/conformance.py"
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module._prepare_x86_disk


def monitor_command(sock: socket.socket, text: str) -> None:
    sock.sendall(text.encode("ascii") + b"\n")


def type_text(sock: socket.socket, text: str) -> None:
    keys = {
        ":": "shift-dot",
        "/": "shift-7",
        "-": "slash",
        ".": "dot",
        " ": "spc",
        "\n": "ret",
    }
    for character in text:
        monitor_command(sock, f"sendkey {keys.get(character, character)} 40")
        time.sleep(0.04)


def wait_serial(path: Path, process: subprocess.Popen, predicate, description: str,
                timeout: float = 90) -> bytes:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if path.exists():
            data = path.read_bytes()
            if predicate(data):
                return data
        if process.poll() is not None:
            raise RuntimeError(
                f"QEMU exited before {description}: {process.returncode}"
            )
        time.sleep(0.1)
    raise TimeoutError(f"timeout waiting for {description}")


def command(sock: socket.socket, serial: Path, process: subprocess.Popen,
            text: str, timeout: float = 120) -> bytes:
    offset = serial.stat().st_size if serial.exists() else 0
    type_text(sock, text + "\n")
    data = wait_serial(
        serial,
        process,
        lambda data: data[offset:].count(b"msh> ") >= 1,
        f"prompt after {text}",
        timeout,
    )
    return data[offset:]


class OneShotServer:
    def __init__(self, port: int, body: bytes, cert: Path = None, key: Path = None):
        self.body = body
        self.context = None
        if cert is not None:
            self.context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            self.context.minimum_version = ssl.TLSVersion.TLSv1_3
            self.context.load_cert_chain(cert, key)
        self.listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        self.listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.listener.bind(("0.0.0.0", port))
        self.listener.listen(1)
        self.listener.settimeout(120)
        self.request = None
        self.error = None
        self.thread = threading.Thread(target=self.run, daemon=True)

    def start(self) -> None:
        self.thread.start()

    def run(self) -> None:
        try:
            connection, _ = self.listener.accept()
            if self.context is not None:
                connection = self.context.wrap_socket(connection, server_side=True)
            with connection:
                connection.settimeout(30)
                request = bytearray()
                while b"\r\n\r\n" not in request:
                    part = connection.recv(4096)
                    if not part:
                        raise RuntimeError("client closed before request")
                    request.extend(part)
                    if len(request) > 8192:
                        raise RuntimeError("request too large")
                self.request = bytes(request)
                if not self.request.startswith(b"GET /probe.txt HTTP/1.1\r\n"):
                    raise RuntimeError(f"unexpected request: {self.request!r}")
                connection.sendall(
                    b"HTTP/1.1 200 OK\r\nContent-Length: "
                    + str(len(self.body)).encode()
                    + b"\r\nConnection: close\r\n\r\n"
                    + self.body
                )
        except BaseException as error:
            self.error = error
        finally:
            self.listener.close()

    def finish(self) -> None:
        self.thread.join(20)
        if self.thread.is_alive():
            raise RuntimeError("test server did not finish")
        if self.error is not None:
            raise self.error
        if self.request is None:
            raise RuntimeError("test server received no request")

    def close(self) -> None:
        self.listener.close()
        self.thread.join(2)


def build_launcher(repo: Path, work: Path) -> Path:
    crate = work / "launcher"
    (crate / "src").mkdir(parents=True)
    (crate / "Cargo.toml").write_text(
        """[package]
name = "fetch-qemu-launcher"
version = "0.1.0"
edition = "2021"

[[bin]]
name = "fetch-qemu-launcher"
path = "src/main.rs"

[profile.release]
panic = "unwind"
opt-level = 1
lto = false
codegen-units = 1
"""
    )
    (crate / "src/main.rs").write_text(
        r'''use std::io::Write;

fn main() {
    let url = match std::env::args().nth(1) {
        Some(url) => url,
        None => {
            eprintln!("usage: fetch-qemu-launcher URL");
            std::process::exit(1);
        }
    };
    let https = url.starts_with("https://");
    let binary = if https { "/bin/fetch-test" } else { "/bin/fetch" };
    let mut command = std::process::Command::new(binary);
    command.arg(&url);
    if https {
        command.env("MANTOS_FETCH_ROOT_STORE", "/test-root.der");
    }
    match command.output() {
        Ok(output) => {
            let mut stdout = std::io::stdout();
            let written = stdout
                .write_all(b"FETCH-BEGIN\n")
                .and_then(|_| stdout.write_all(&output.stdout))
                .and_then(|_| stdout.write_all(b"FETCH-END\n"))
                .and_then(|_| stdout.flush());
            if written.is_err() {
                std::process::exit(1);
            }
            let _ = std::io::stderr().write_all(&output.stderr);
            match output.status.code() {
                Some(0) => {}
                Some(code) => std::process::exit(code),
                None => std::process::exit(1),
            }
        }
        Err(error) => {
            eprintln!("fetch-qemu-launcher: {error}");
            std::process::exit(1);
        }
    }
}
'''
    )
    environment = os.environ.copy()
    environment["CARGO_TARGET_DIR"] = str(work / "host-target")
    subprocess.run(
        [cargo(), f"+{NIGHTLY}", "generate-lockfile"],
        cwd=crate,
        env=environment,
        check=True,
    )
    environment.update({
        "MANTOS_HTTPS_CRATE": str(crate),
        "MANTOS_HTTPS_BIN": "fetch-qemu-launcher",
        "MANTOS_HTTPS_OUTPUT": str(work / "fetch-qemu-launcher"),
        "MANTOS_HTTPS_CACHE": str(work / "std-cache"),
        "MANTOS_HTTPS_WORK": str(work / "std-work"),
        "MANTOS_HTTPS_LOCK": str(work / "std-work.lock"),
    })
    with (work / "build.log").open("wb") as log:
        subprocess.run(
            [
                "bash",
                str(repo / "tools/std/https_build.sh"),
                "x86_64-unknown-mantos",
                "build",
            ],
            cwd=repo,
            env=environment,
            stdout=log,
            stderr=subprocess.STDOUT,
            check=True,
        )
    return work / "fetch-qemu-launcher"


def build_fetch(repo: Path, work: Path) -> Path:
    """Build the private-CA variant; production fetch keeps embedded roots."""
    environment = os.environ.copy()
    environment.update({
        "MANTOS_HTTPS_CRATE": str(repo / "programs/fetch"),
        "MANTOS_HTTPS_BIN": "fetch",
        "MANTOS_HTTPS_OUTPUT": str(work / "fetch-test"),
        "MANTOS_HTTPS_CACHE": str(work / "std-cache"),
        "MANTOS_HTTPS_WORK": str(work / "std-work"),
        "MANTOS_HTTPS_LOCK": str(work / "std-work.lock"),
        "MANTOS_HTTPS_FEATURES": "std-https-test",
    })
    subprocess.run(
        [
            "bash",
            str(repo / "tools/std/https_build.sh"),
            "x86_64-unknown-mantos",
            "build",
        ],
        cwd=repo,
        env=environment,
        check=True,
    )
    return work / "fetch-test"


def install_disk(repo: Path, args: argparse.Namespace, work: Path,
                 launcher: Path, fetch_test: Path, root: Path) -> Path:
    prepare_repo = args.prepare_src.resolve() if args.prepare_src else repo
    prepare = load_prepare(prepare_repo)
    disk = prepare(args.base_disk.resolve(), args.kernel.resolve(), work,
                   "fetch-qemu", "disk.img")
    files = [
        (args.msh.resolve(), "/bin/msh"),
        (args.elf.resolve(), "/bin/fetch"),
        (fetch_test, "/bin/fetch-test"),
        (launcher, "/bin/fetch-qemu-launcher"),
        (root.resolve(), "/test-root.der"),
    ]
    for source, destination in files:
        subprocess.run(
            [
                "mcopy", "-o", "-i", f"{disk}@@{PARTITION}",
                str(source), f"::{destination}",
            ],
            check=True,
        )
    return disk


def extract_response(output: bytes) -> bytes:
    marker = b"FETCH-BEGIN\n"
    end = b"FETCH-END\n"
    if marker not in output or end not in output.split(marker, 1)[1]:
        raise RuntimeError(f"missing launcher response markers: {output!r}")
    return output.split(marker, 1)[1].split(end, 1)[0]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--kernel-src", type=Path, required=True)
    parser.add_argument("--prepare-src", type=Path)
    parser.add_argument("--base-disk", type=Path, required=True)
    parser.add_argument("--kernel", type=Path, required=True)
    parser.add_argument("--elf", type=Path, required=True)
    parser.add_argument("--msh", type=Path, required=True)
    parser.add_argument("--work-dir", type=Path, required=True)
    parser.add_argument("--monitor-port", type=int, default=4445)
    parser.add_argument("--qemu", default="qemu-system-x86_64")
    args = parser.parse_args()
    repo = args.kernel_src.resolve()
    work = args.work_dir.resolve()
    if work == repo or repo in work.parents:
        parser.error("--work-dir must be outside the repository")
    work.mkdir(parents=True, exist_ok=True)
    run = work / "run"
    if run.exists():
        shutil.rmtree(run)
    run.mkdir()
    serial = work / "serial.log"
    if serial.exists():
        serial.unlink()
    script_copy = work / "fetch_qemu.py"
    if Path(__file__).resolve() != script_copy.resolve():
        shutil.copy2(__file__, script_copy)

    qemu = None
    monitor = None
    qemu_stderr = None
    servers = []
    commands = []
    responses = {}
    requests = {}
    result = {"commands": commands, "responses": {}, "requests": requests}
    try:
        launcher = build_launcher(repo, run)
        fetch_test = build_fetch(repo, run)
        certificate_dir = run / "certificates"
        certificate_dir.mkdir()
        root, cert, key = make_certificates(certificate_dir)
        disk = install_disk(repo, args, run, launcher, fetch_test, root)
        tls = OneShotServer(8443, HTTPS_BODY, cert, key)
        http = OneShotServer(8080, HTTP_BODY)
        servers = [tls, http]
        for server in servers:
            server.start()
        rtc_base = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%S")
        qemu_arguments = [
            args.qemu,
            "-display", "none",
            "-monitor", f"tcp:127.0.0.1:{args.monitor_port},server=on,wait=off",
            "-no-shutdown",
            "-rtc", f"base={rtc_base},clock=vm",
            "-serial", f"file:{serial}",
            "-drive", f"file={disk},format=raw,snapshot=on",
            "-netdev", "user,id=net0,restrict=off",
            "-device", "e1000,netdev=net0",
            "-cpu", "qemu64,+rdrand",
        ]
        result["qemu_arguments"] = qemu_arguments
        qemu_stderr = (work / "qemu.stderr.log").open("wb")
        qemu = subprocess.Popen(
            qemu_arguments,
            stdout=subprocess.DEVNULL,
            stderr=qemu_stderr,
        )
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            try:
                monitor = socket.create_connection(
                    ("127.0.0.1", args.monitor_port), 1
                )
                break
            except OSError:
                if qemu.poll() is not None:
                    raise RuntimeError(f"QEMU exited: {qemu.returncode}")
                time.sleep(0.1)
        if monitor is None:
            raise RuntimeError("QEMU monitor did not start")
        monitor.settimeout(5)
        monitor.recv(4096)
        wait_serial(serial, qemu, lambda data: b"K> " in data,
                    "kernel prompt", 120)
        commands.append("msh")
        command(monitor, serial, qemu, "msh", 30)
        wait_serial(serial, qemu, lambda data: b"10.0.2.15" in data,
                    "DHCP address", 30)
        time.sleep(1)
        commands.append("date")
        date_output = command(monitor, serial, qemu, "date", 30)
        print(date_output.decode("utf-8", "replace"), end="", flush=True)
        import re
        match = re.search(
            rb"(\d{4})-(\d{2})-(\d{2}) (\d{2}):(\d{2}):(\d{2}) UTC",
            date_output,
        )
        if not match:
            raise RuntimeError(f"guest UTC was not available: {date_output!r}")
        guest_time = datetime(*[int(value) for value in match.groups()],
                              tzinfo=timezone.utc)
        if abs((datetime.now(timezone.utc) - guest_time).total_seconds()) > 120:
            raise RuntimeError(f"guest UTC is not current: {date_output!r}")
        result["guest_utc"] = guest_time.isoformat()
        print(f"UTC verified: {guest_time.isoformat()}", flush=True)

        https_url = "https://10.0.2.2:8443/probe.txt"
        commands.append(f"/bin/fetch-qemu-launcher {https_url}")
        https_output = command(
            monitor, serial, qemu, commands[-1], 120
        )
        print(https_output.decode("utf-8", "replace"), end="", flush=True)
        responses["https"] = extract_response(https_output)
        result["responses"]["https"] = responses["https"].hex()
        if responses["https"] != HTTPS_BODY:
            raise RuntimeError(
                f"unexpected HTTPS bytes: {responses['https']!r}"
            )
        tls.finish()
        requests["https"] = tls.request.decode("ascii", "replace")

        http_url = "http://10.0.2.2:8080/probe.txt"
        commands.append(f"/bin/fetch-qemu-launcher {http_url}")
        http_output = command(
            monitor, serial, qemu, commands[-1], 120
        )
        print(http_output.decode("utf-8", "replace"), end="", flush=True)
        responses["http"] = extract_response(http_output)
        result["responses"]["http"] = responses["http"].hex()
        if responses["http"] != HTTP_BODY:
            raise RuntimeError(
                f"unexpected HTTP bytes: {responses['http']!r}"
            )
        http.finish()
        requests["http"] = http.request.decode("ascii", "replace")
        result["status"] = "passed"
        (work / "result.json").write_text(
            json.dumps({
                **result,
                "responses_hex": {
                    name: value.hex() for name, value in responses.items()
                },
            }, indent=2
        )
        )
        print("FOCUSED FETCH QEMU CHECK PASSED", flush=True)
        print(f"HTTPS response bytes: {responses['https']!r}", flush=True)
        print(f"HTTP response bytes: {responses['http']!r}", flush=True)
        return 0
    except BaseException as error:
        result["status"] = "failed"
        result["error"] = str(error)
        (work / "result.json").write_text(json.dumps(result, indent=2))
        traceback.print_exc()
        print(f"serial evidence: {serial}", file=sys.stderr)
        print(f"result evidence: {work / 'result.json'}", file=sys.stderr)
        return 1
    finally:
        if monitor is not None:
            monitor.close()
        if qemu is not None and qemu.poll() is None:
            qemu.terminate()
            try:
                qemu.wait(timeout=5)
            except subprocess.TimeoutExpired:
                qemu.kill()
                qemu.wait(timeout=5)
        for server in servers:
            server.close()
        if qemu_stderr is not None:
            qemu_stderr.close()
        if run.exists():
            shutil.rmtree(run)
        print(f"retained script: {script_copy}", flush=True)
        print(f"retained serial log: {serial}", flush=True)


if __name__ == "__main__":
    raise SystemExit(main())
