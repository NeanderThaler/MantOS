"""Run a startup probe or a real compiler on a disposable PC disk snapshot."""

import argparse
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "qemu"))

from dns_qemu_test import wait_serial
from ping_qemu_test import type_ping_command
from qemu_regression import _stop_process


ABNORMAL_TERMINATION = (
    b"Program ended with status",
    b"Program stopped by a fault",
    b"Program was killed",
)


def has_fault_or_killed(output):
    return b"Program stopped by a fault" in output or b"Program was killed" in output


def has_abnormal_termination(output):
    return any(marker in output for marker in ABNORMAL_TERMINATION)


def check_output(output, program):
    lines = output.decode(errors="replace").splitlines()
    expected = r"rustc \d+\.\d+\.\d+.*" if program == "rustc" else "compiler startup probe ok"
    if not any(re.fullmatch(expected, line) for line in lines) or has_abnormal_termination(output):
        raise RuntimeError(f"{program} --version failed: {output!r}")


def check_cargo_queries(output):
    if b"compiler queries ok" not in output.splitlines() or has_abnormal_termination(output):
        raise RuntimeError("Cargo compiler queries failed")


def check_std_output(output):
    if b"native std ok" not in output.splitlines() or has_abnormal_termination(output):
        raise RuntimeError("std program did not print the expected line and exit cleanly")


def check_float_thread_output(output):
    if b"float thread ok" not in output.splitlines() or has_abnormal_termination(output):
        raise RuntimeError("threaded floating-point state check failed")


def check_offline_cargo_output(output):
    if (b"Hello, MantOS!" not in output.splitlines()
            or has_abnormal_termination(output) or b"error:" in output):
        raise RuntimeError("offline Cargo program did not print the expected greeting")


def command(process, serial, text, timeout=180):
    start = serial.stat().st_size
    for index, part in enumerate((text + "\n").split("@")):
        if index:
            process.stdin.write(b"sendkey alt_r-q 40\n")
            process.stdin.flush()
            time.sleep(0.08)
        type_ping_command(process, part)
    output = wait_serial(serial, process, lambda data: b"msh> " in data[start:],
                         "return to shell", timeout)[start:]
    print(output.decode(errors="replace"), flush=True)
    return output


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--disk", type=Path, required=True)
    parser.add_argument("--name", choices=("probe", "rustc"), required=True)
    parser.add_argument("--core", action="store_true", help="compile, link and run the core example")
    parser.add_argument("--alloc", action="store_true", help="compile and run the arena-backed Vec example")
    parser.add_argument("--pair", action="store_true", help="compile and link two Rust crates")
    parser.add_argument("--float", action="store_true", help="compile and run the floating-point ABI probe")
    parser.add_argument("--std", action="store_true", help="compile, link and run a standard library program")
    parser.add_argument("--float-thread", action="store_true",
                        help="check XMM state across a thread switch (requires --std)")
    parser.add_argument("--offline-cargo", action="store_true",
                        help="build and run the recursive local path-dependency fixture")
    parser.add_argument("--cargo-queries", action="store_true",
                        help="check rustc queries used by Cargo")
    args = parser.parse_args()
    if args.float_thread and not args.std:
        parser.error("--float-thread requires --std")
    if (args.core or args.alloc or args.pair or args.float or args.std or args.offline_cargo
            or args.cargo_queries) and args.name != "rustc":
        parser.error("compilation checks require --name rustc")
    with tempfile.TemporaryDirectory() as directory:
        serial = Path(directory) / "serial.log"
        process = subprocess.Popen([
            "qemu-system-x86_64", "-m", "512M", "-display", "none", "-monitor", "stdio",
            "-no-shutdown", "-nic", "none", "-serial", f"file:{serial}",
            "-drive", f"file={args.disk},format=raw,snapshot=on",
        ], stdin=subprocess.PIPE, stdout=subprocess.DEVNULL)
        try:
            wait_serial(serial, process, lambda data: b"K> " in data, "boot")
            type_ping_command(process, "msh\n")
            wait_serial(serial, process, lambda data: b"msh> " in data, "shell")
            check_output(command(process, serial, f"/bin/{args.name} --version"), args.name)
            if args.cargo_queries:
                check_cargo_queries(command(process, serial, "/bin/cargo-probe"))
            for enabled, commands, result, status in (
                (args.core, ("/bin/rustc @/args", "/bin/ld /hello.o /answer"), "answer", 42),
                (args.alloc, ("/bin/rustc @/vecargs", "/bin/ld /vec.o /vector"), "vector", 73),
                (args.pair, ("/bin/rustc @/libargs", "/bin/rustc @/mainargs",
                             "/bin/ld /main.o /paired /libpair.rlib"), "paired", 87),
                (args.float, ("/bin/rustc @/floatlibargs", "/bin/rustc @/floatmainargs",
                              "/bin/ld /floatmain.o /floatapp /libfloatlib.rlib"), "floatapp", 91),
            ):
                if not enabled:
                    continue
                for text in commands:
                    output = command(process, serial, text)
                    if has_abnormal_termination(output) or b"error:" in output:
                        raise RuntimeError(f"failed: {text}")
                output = command(process, serial, f"/{result}")
                expected = f"Program ended with status {status}".encode()
                if (expected not in output.splitlines() or has_fault_or_killed(output)
                        or any(line.startswith(b"Program ended with status ") and line != expected
                               for line in output.splitlines())):
                    raise RuntimeError(f"compiled program did not return {status}")
            if args.std:
                for text in ("/bin/rustc @/stdargs", "/bin/ld /stdtest.o /stdapp /runtime.a"):
                    output = command(process, serial, text)
                    if has_abnormal_termination(output) or b"error:" in output:
                        raise RuntimeError(f"failed: {text}")
                check_std_output(command(process, serial, "/stdapp"))
            if args.float_thread:
                for text in (
                    "/bin/rustc @/floatthreadargs",
                    "/bin/ld /floatthread-rust.o /floatthread /runtime.a",
                ):
                    output = command(process, serial, text)
                    if has_abnormal_termination(output) or b"error:" in output:
                        raise RuntimeError(f"failed: {text}")
                check_float_thread_output(command(process, serial, "/floatthread"))
            if args.offline_cargo:
                output = command(process, serial,
                                 "/bin/cargo build --offline --manifest-path /project/cargo.toml",
                                 timeout=600)
                if (has_abnormal_termination(output) or b"error:" in output
                        or b"cargo: " in output):
                    raise RuntimeError("offline Cargo build failed")
                check_offline_cargo_output(command(process, serial, "/project/target/debug/cargo-probe"))
        finally:
            _stop_process(process)


if __name__ == "__main__":
    main()
