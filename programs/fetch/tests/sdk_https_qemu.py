#!/usr/bin/env python3
"""Validate direct SDK HTTPS APIs and optional public fetch in one PC VM.

The private-CA client is test-only. The production fetch is invoked directly,
without MANTOS_FETCH_ROOT_STORE, for the optional external-network check.
"""

import argparse
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import re
import shutil
import socket
import subprocess
import sys
import time
import traceback

import fetch_qemu as common
from certificates import make_certificates

SDK_GET_BODY = b"sdk-get-ok\n"
SDK_FAMILY_BODY = b"sdk-family-ok\n"
PARTITION = 1048576


def prepare_client(repo: Path, crate: Path) -> None:
    (crate / "src").mkdir(parents=True)
    sdk = json.dumps(str(repo / "programs" / "sdk"))
    (crate / "Cargo.toml").write_text(
        f"""[package]
name = "sdk-https-client"
version = "0.1.0"
edition = "2021"

[[bin]]
name = "sdk-https-client"
path = "src/main.rs"

[dependencies]
mantos-sdk = {{ path = {sdk}, features = ["std-https", "std-https-test"] }}

[profile.release]
panic = "unwind"
opt-level = 1
lto = false
codegen-units = 1

[lints.rust]
unexpected_cfgs = {{ level = "warn", check-cfg = ['cfg(target_os, values("mantos"))'] }}
"""
    )
    (crate / "src/main.rs").write_text(
        r'''use mantos_sdk::fetch::{get, get_with_family};
use std::io::{self, Write};

mantos_sdk::mantos_https_random_backend!();

const LIMIT: usize = 1024 * 1024;

fn report(
    name: &str,
    result: mantos_sdk::fetch::Result<(
        mantos_sdk::fetch::Response,
        Vec<u8>,
    )>,
) -> bool {
    match result {
        Ok((response, body)) => {
            let header = format!("{name} status={}\n{name}-BEGIN\n", response.status);
            let mut output = io::stdout();
            let written = output
                .write_all(header.as_bytes())
                .and_then(|_| output.write_all(&body))
                .and_then(|_| output.write_all(format!("{name}-END\n").as_bytes()))
                .and_then(|_| output.flush());
            if written.is_err() {
                return false;
            }
            response.status == 200
        }
        Err(error) => {
            let _ = writeln!(io::stderr(), "{name}: {}: {:?}", error.message, error.detail);
            false
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() != 2 {
        eprintln!("usage: sdk-https-client HTTPS_URL HTTPS_URL");
        std::process::exit(1);
    }
    let first = report("get", get(&args[0], LIMIT, |_, _| {}));
    let second = report(
        "family",
        get_with_family(&args[1], LIMIT, false, |_, _| {}),
    );
    if !first || !second {
        std::process::exit(1);
    }
}
'''
    )


def prepare_launcher(crate: Path) -> None:
    (crate / "src").mkdir(parents=True)
    (crate / "Cargo.toml").write_text(
        """[package]
name = "sdk-https-launcher"
version = "0.1.0"
edition = "2021"

[[bin]]
name = "sdk-https-launcher"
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
    let args: Vec<String> = std::env::args().skip(1).collect();
    let production = args.len() == 2 && args[0] == "--production";
    let sdk = args.len() == 3 && args[0] == "--sdk";
    if !production && !sdk {
        eprintln!("usage: sdk-https-launcher --sdk HTTPS_URL HTTPS_URL | --production URL");
        std::process::exit(1);
    }
    let mut command = if production {
        std::process::Command::new("/bin/fetch")
    } else {
        std::process::Command::new("/bin/sdk-https-client")
    };
    if production {
        command.arg(&args[1]);
        command.env_remove("MANTOS_FETCH_ROOT_STORE");
        command.env_remove("MANTOS_FETCH_NOW");
    } else {
        command.args(&args[1..]);
        command.env("MANTOS_FETCH_ROOT_STORE", "/test-root.der");
    }
    match command.output() {
        Ok(output) => {
            let mut stdout = std::io::stdout();
            let status = output.status.code().unwrap_or(-1);
            let written = if production {
                stdout
                    .write_all(b"PRODUCTION-BEGIN\n")
                    .and_then(|_| stdout.write_all(&output.stdout))
                    .and_then(|_| stdout.write_all(
                        format!("PRODUCTION-END status={status}\n").as_bytes(),
                    ))
            } else {
                stdout.write_all(&output.stdout)
            }
            .and_then(|_| stdout.write_all(&output.stderr))
            .and_then(|_| stdout.flush());
            let _ = std::io::stderr().write_all(&output.stderr);
            if written.is_err() {
                std::process::exit(1);
            }
            match output.status.code() {
                Some(0) => {}
                Some(code) => std::process::exit(code),
                None => std::process::exit(1),
            }
        }
        Err(error) => {
            eprintln!("sdk-https-launcher: {error}");
            std::process::exit(1);
        }
    }
}
'''
    )


def build_std(repo: Path, work: Path, evidence: Path, crate: Path, binary: str) -> Path:
    output = work / binary
    environment = os.environ.copy()
    environment["CARGO_TARGET_DIR"] = str(work / "host-target")
    subprocess.run(
        [common.cargo(), f"+{common.NIGHTLY}", "generate-lockfile"],
        cwd=crate,
        env=environment,
        check=True,
    )
    environment.update({
        "MANTOS_HTTPS_CRATE": str(crate),
        "MANTOS_HTTPS_BIN": binary,
        "MANTOS_HTTPS_OUTPUT": str(output),
        "MANTOS_HTTPS_CACHE": str(work / "std-cache"),
        "MANTOS_HTTPS_WORK": str(work / "std-work"),
        "MANTOS_HTTPS_LOCK": str(work / "std-work.lock"),
    })
    environment.pop("MANTOS_HTTPS_FEATURES", None)
    with (evidence / f"{binary}-build.log").open("wb") as log:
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
    return output


def install_disk(repo: Path, args: argparse.Namespace, work: Path,
                 client: Path, launcher: Path, root: Path) -> Path:
    prepare_repo = args.prepare_src.resolve() if args.prepare_src else repo
    prepare = common.load_prepare(prepare_repo)
    disk = prepare(args.base_disk.resolve(), args.kernel.resolve(), work,
                   "sdk-https", "disk.img")
    files = [
        (args.msh.resolve(), "/bin/msh"),
        (args.elf.resolve(), "/bin/fetch"),
        (client, "/bin/sdk-https-client"),
        (launcher, "/bin/sdk-https-launcher"),
        (root.resolve(), "/test-root.der"),
    ]
    for source, destination in files:
        subprocess.run(
            ["mcopy", "-o", "-i", f"{disk}@@{PARTITION}",
             str(source), f"::{destination}"],
            check=True,
        )
    return disk


def extract_marked(output: bytes, name: str) -> bytes:
    begin = f"{name}-BEGIN\n".encode()
    end = f"{name}-END\n".encode()
    if begin not in output or end not in output.split(begin, 1)[1]:
        raise RuntimeError(f"missing {name} response markers: {output!r}")
    return output.split(begin, 1)[1].split(end, 1)[0]


def public_download(monitor: socket.socket, serial: Path,
                    process: subprocess.Popen, url: str | None) -> dict:
    result = {"url": url, "status": "not-run"}
    if url is None:
        return result
    try:
        output = common.command(
            monitor, serial, process,
            f"/bin/sdk-https-launcher --production {url}", 180,
        )
    except TimeoutError as error:
        result.update(status="network-limitation", error=str(error))
        return result
    result["output"] = output.decode("utf-8", "replace")[-4000:]
    status = re.search(rb"PRODUCTION-END status=(-?\d+)", output)
    if status is None:
        result["status"] = "failed"
        return result
    exit_status = int(status.group(1))
    result["exit_status"] = exit_status
    network_errors = (
        b"could not resolve host", b"could not connect", b"connection timed out",
        b"connection refused", b"no answer from server", b"no answer for 30 seconds",
        b"could not read or write connection",
    )
    if exit_status == 0:
        result["status"] = "completed"
    elif any(marker in output for marker in network_errors):
        result["status"] = "network-limitation"
    else:
        result["status"] = "failed"
    return result


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--kernel-src", type=Path, required=True)
    parser.add_argument("--prepare-src", type=Path)
    parser.add_argument("--base-disk", type=Path, required=True)
    parser.add_argument("--kernel", type=Path, required=True)
    parser.add_argument("--elf", type=Path, required=True,
                        help="production fetch binary")
    parser.add_argument("--msh", type=Path, required=True)
    parser.add_argument("--work-dir", type=Path, required=True)
    parser.add_argument("--monitor-port", type=int, default=4456)
    parser.add_argument("--qemu", default="qemu-system-x86_64")
    parser.add_argument("--public-url", default="https://example.com/")
    parser.add_argument("--skip-public", action="store_true")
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
    script_copy = work / "sdk_https_qemu.py"
    if Path(__file__).resolve() != script_copy.resolve():
        shutil.copy2(__file__, script_copy)
    for name in ("fetch_qemu.py", "certificates.py"):
        source = Path(__file__).resolve().parent / name
        destination = work / name
        if source.resolve() != destination.resolve():
            shutil.copy2(source, destination)

    qemu = None
    monitor = None
    qemu_stderr = None
    servers = []
    commands = []
    requests = {}
    result = {"commands": commands, "requests": requests,
              "sdk": {}, "public": {}}
    try:
        client_crate = run / "sdk-client"
        prepare_client(repo, client_crate)
        client = build_std(repo, run, work, client_crate, "sdk-https-client")
        launcher_crate = run / "sdk-launcher"
        prepare_launcher(launcher_crate)
        launcher = build_std(repo, run, work, launcher_crate, "sdk-https-launcher")
        certificate_dir = run / "certificates"
        certificate_dir.mkdir()
        root, cert, key = make_certificates(certificate_dir)
        disk = install_disk(repo, args, run, client, launcher, root)
        get_server = common.OneShotServer(8443, SDK_GET_BODY, cert, key)
        family_server = common.OneShotServer(8444, SDK_FAMILY_BODY, cert, key)
        servers = [get_server, family_server]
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
        qemu = subprocess.Popen(qemu_arguments, stdout=subprocess.DEVNULL,
                                stderr=qemu_stderr)
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            try:
                monitor = socket.create_connection(("127.0.0.1", args.monitor_port), 1)
                break
            except OSError:
                if qemu.poll() is not None:
                    raise RuntimeError(f"QEMU exited: {qemu.returncode}")
                time.sleep(0.1)
        if monitor is None:
            raise RuntimeError("QEMU monitor did not start")
        monitor.settimeout(5)
        monitor.recv(4096)
        common.wait_serial(serial, qemu, lambda data: b"K> " in data,
                           "kernel prompt", 120)
        commands.append("msh")
        common.command(monitor, serial, qemu, "msh", 30)
        common.wait_serial(serial, qemu, lambda data: b"10.0.2.15" in data,
                           "DHCP address", 30)
        time.sleep(1)
        commands.append("date")
        date_output = common.command(monitor, serial, qemu, "date", 30)
        print(date_output.decode("utf-8", "replace"), end="", flush=True)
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

        get_url = "https://10.0.2.2:8443/probe.txt"
        family_url = "https://10.0.2.2:8444/probe.txt"
        sdk_command = f"/bin/sdk-https-launcher --sdk {get_url} {family_url}"
        commands.append(sdk_command)
        sdk_output = common.command(monitor, serial, qemu, sdk_command, 180)
        print(sdk_output.decode("utf-8", "replace"), end="", flush=True)
        get_body = extract_marked(sdk_output, "get")
        family_body = extract_marked(sdk_output, "family")
        if get_body != SDK_GET_BODY or family_body != SDK_FAMILY_BODY:
            raise RuntimeError(
                f"unexpected direct SDK bodies: {get_body!r}, {family_body!r}"
            )
        result["sdk"] = {
            "get": get_body.hex(),
            "get_with_family": family_body.hex(),
        }
        for name, server in zip(("get", "get_with_family"), servers):
            server.finish()
            requests[name] = server.request.decode("ascii", "replace")
        print("DIRECT SDK HTTPS APIs PASSED", flush=True)

        public_url = None if args.skip_public else args.public_url
        commands.append(
            f"/bin/sdk-https-launcher --production {public_url}"
            if public_url else "public fetch skipped"
        )
        result["public"] = public_download(monitor, serial, qemu, public_url)
        if result["public"]["status"] == "failed":
            raise RuntimeError(f"public production fetch failed: {result['public']}")
        if result["public"]["status"] == "network-limitation":
            print(f"PUBLIC NETWORK LIMITATION: {result['public']}", flush=True)
        else:
            print(f"PUBLIC PRODUCTION FETCH: {result['public']}", flush=True)
        result["status"] = "passed"
        (work / "result.json").write_text(json.dumps(result, indent=2))
        print("FOCUSED DIRECT SDK QEMU CHECK PASSED", flush=True)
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
