#!/usr/bin/env python3
"""Run the stdhello and panic binaries in a disposable PC QEMU disk."""

import argparse
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools"))
from qemu_regression import (  # noqa: E402
    _free_port,
    _mcopy,
    _password_file,
    _prepare_x86_disk,
    _qemu_command,
    _read_until,
    _stop_process,
    _telnet,
    _monitor,
)

PASSWORD = b"std-test-password"


def wait_serial(path, process, needle, timeout=45):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if path.exists() and needle in path.read_bytes():
            return
        if process.poll() is not None:
            raise RuntimeError(f"QEMU exited with {process.returncode}")
        time.sleep(0.1)
    data = path.read_bytes() if path.exists() else b""
    raise TimeoutError(f"waiting for {needle!r}: {data!r}")


def connect(port):
    deadline = time.monotonic() + 15
    while True:
        try:
            return _telnet(port, 20, PASSWORD)
        except (OSError, RuntimeError):
            if time.monotonic() >= deadline:
                raise
            time.sleep(0.5)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=ROOT)
    parser.add_argument("--disk", type=Path, default=Path.home() / ".cache/mantos-qa/disk.img")
    parser.add_argument("--kernel", type=Path)
    parser.add_argument("--program", type=Path)
    parser.add_argument("--panic-program", type=Path)
    parser.add_argument("--run-dir", type=Path)
    args = parser.parse_args()
    root = args.root.resolve()
    sys.path.insert(0, str(root / "tools"))
    cache = Path.home() / ".cache/mantos-qa/std"
    program = args.program or cache / "bin/x86_64-unknown-mantos/stdhello"
    panic_program = args.panic_program or cache / "bin/x86_64-unknown-mantos/stdhello-panic"
    kernel = args.kernel or root / "kernel/x64/kernel64.bin"
    run_dir = args.run_dir or cache / "check-pc"
    run_dir.mkdir(parents=True, exist_ok=True)
    disk = _prepare_x86_disk(args.disk, kernel, run_dir)
    for folder in ("::/MantOS", "::/MantOS/conf"):
        subprocess.run(["mmd", "-D", "s", "-i", f"{disk}@@1048576", folder],
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    startup = run_dir / "startup.yml"
    startup.write_text(
        "programs:\n  - /bin/telnetd\n  - /bin/stdhello " + "x" * 600 + "\n"
    )
    _mcopy(disk, str(startup), "::/MantOS/conf/startup.yml")
    _mcopy(disk, str(_password_file(run_dir, PASSWORD)), "::/MantOS/conf/password.yml")
    _mcopy(disk, str(program), "::/bin/stdhello")
    _mcopy(disk, str(panic_program), "::/bin/stdhello-panic")
    stdin_file = run_dir / "stdin.txt"
    stdin_file.write_bytes(b"terminal\n")
    _mcopy(disk, str(stdin_file), "::/stdin.txt")
    msh = root / "programs/msh/target/x86_64-unknown-none/release/msh"
    if msh.is_file():
        _mcopy(disk, str(msh), "::/bin/msh")
    telnetd = root / "programs/telnetd/target/x86_64-unknown-none/release/telnetd"
    if telnetd.is_file():
        _mcopy(disk, str(telnetd), "::/bin/telnetd")
    port = _free_port()
    telnet_port = _free_port()
    serial = run_dir / "serial.log"
    process = subprocess.Popen(
        _qemu_command("qemu-system-x86_64", serial, disk, port, telnet_port),
        stdin=subprocess.PIPE,
        stdout=subprocess.DEVNULL,
    )
    try:
        wait_serial(serial, process, b"telnetd: listening")
        wait_serial(serial, process, b"long-arg 600")
        with connect(telnet_port) as client:
            client.sendall(b"/bin/stdhello read-long-result\r\n")
            output = _read_until(client, b"msh> ")
            print(output.decode("utf-8", "replace"))
            if b"long-result 600" not in output:
                raise RuntimeError(f"long argument was not preserved: {output!r}")
            client.sendall(b"/bin/stdhello alpha beta alpha\r\n")
            output = _read_until(client, b"msh> ")
            print(output.decode("utf-8", "replace"))
            if (b'Hello from std: {"alpha": 2, "beta": 1}' not in output
                    or b"sum 385" not in output):
                raise RuntimeError(f"unexpected stdhello output: {output!r}")
            client.sendall(b"cat /stdin.txt | /bin/stdhello read-stdin\r\n")
            output = _read_until(client, b"msh> ")
            print(output.decode("utf-8", "replace"))
            if b"stdin terminal" not in output:
                raise RuntimeError(f"stdin pipe missing: {output!r}")
            client.sendall(b"/bin/stdhello time-test\r\n")
            output = _read_until(client, b"msh> ")
            print(output.decode("utf-8", "replace"))
            if b"time sleep-ok wall-ok" not in output:
                raise RuntimeError(f"time support missing: {output!r}")
            client.sendall(b"/bin/stdhello env-test\r\n")
            output = _read_until(client, b"msh> ")
            print(output.decode("utf-8", "replace"))
            if b"env var-ok cwd-ok " not in output:
                raise RuntimeError(f"environment support missing: {output!r}")
            client.sendall(b"/bin/stdhello files-test\r\n")
            output = _read_until(client, b"msh> ")
            print(output.decode("utf-8", "replace"))
            if b"files ok" not in output:
                raise RuntimeError(f"file support missing: {output!r}")
            client.sendall(b"/bin/stdhello-panic\r\n")
            panic = _read_until(client, b"msh> ")
            print(panic.decode("utf-8", "replace"))
            if b"stdhello panic" not in panic:
                raise RuntimeError(f"panic message missing: {panic!r}")
            if b"Executable exited with an error" not in panic:
                raise RuntimeError(f"panic did not report a nonzero exit: {panic!r}")
    finally:
        try:
            _monitor(process, "quit")
        except (OSError, BrokenPipeError):
            pass
        _stop_process(process)


if __name__ == "__main__":
    main()
