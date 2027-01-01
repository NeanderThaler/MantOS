#!/usr/bin/env python3
"""Run the ARMv6 std binaries through the emulated Pi and a USB stick."""

import argparse
import os
import socket
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools"))
sys.path.insert(0, str(ROOT / "tools/checks/arm"))
sys.path.insert(0, str(ROOT / "tools/qemu"))
from check_native_log import device_tree  # noqa: E402
import check_system  # noqa: E402
from check_system import StickUser, System, make_usb_fat32  # noqa: E402
from std.network import arm_udp_peer, check_arm_network  # noqa: E402
from std import upstream  # noqa: E402
from std.check import require_panic_exit  # noqa: E402


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", type=Path, help="serial-network image with the emulated neighbor as DNS server (--dns 192.168.178.27)")
    parser.add_argument("--build-image", action="store_true",
                        help="build a system image with --seconds 0 before running")
    parser.add_argument("--program", type=Path, required=True)
    parser.add_argument("--panic-program", type=Path, required=True)
    parser.add_argument("--test-program", type=Path, required=True)
    parser.add_argument("--crate-dir", type=Path)
    parser.add_argument("--qemu", default="qemu-system-arm")
    parser.add_argument("--password", default="std-test-password")
    parser.add_argument("--run-dir", type=Path)
    args = parser.parse_args()
    if not args.image and not args.build_image:
        parser.error("provide --image or use --build-image (which builds with --seconds 0)")
    check_system.PASSWORD = args.password.encode()
    cache = Path.home() / ".cache/mantos-qa/std"
    crate_dir = args.crate_dir
    crate_programs = {}
    if crate_dir is not None:
        crate_programs = {
            "lexopt_memchr": ("/tmp/lexopt_memchr l hello", "lexopt l 2\r\n"),
            "serde_json_example": ("/tmp/serde_json_example /usb/std-crate-input.json", "serde_json MantOS 3\r\n"),
            "scoped_io": ("/tmp/scoped_io /usb/std-crate-input.json", "scoped I/O ok 3\r\n"),
            "regex_example": ("/tmp/regex_example", "regex true\r\n"),
            "pico_args_example": ("/tmp/pico_args_example --name MantOS", "pico-args MantOS\r\n"),
        }
        for name in crate_programs:
            source = crate_dir / name
            if not source.is_file():
                parser.error(f"missing crate example: {source}")
    if args.build_image:
        env = os.environ.copy()
        env["MANTOS_PASSWORD"] = args.password
        subprocess.run([
            sys.executable, str(ROOT / "tools/build/arm_build.py"),
            "--system", "--serial-network", "--seconds", "0",
            "--dns", socket.inet_ntoa(check_system.NEIGHBOR),
        ], cwd=ROOT, env=env, check=True)
        args.image = ROOT / "kernel/arm/rust/target/kernel/armv6-none-eabi/mantos-system-serial.bin"
    directory = args.run_dir or cache / "check-arm"
    directory.mkdir(parents=True, exist_ok=True)
    stick = directory / "stick.img"
    make_usb_fat32(stick)
    for source, name in ((args.program, "stdhello"), (args.panic_program, "stdhello-panic"), (args.test_program, "stdtest")):
        subprocess.run(["mcopy", "-o", "-i", f"{stick}@@4096", str(source), f"::/{name}"], check=True)
    for name in crate_programs:
        subprocess.run(["mcopy", "-o", "-i", f"{stick}@@4096", str(crate_dir / name), f"::/{name}"], check=True)
    (directory / "stdin.txt").write_bytes(b"terminal\n")
    subprocess.run(["mcopy", "-o", "-i", f"{stick}@@4096", str(directory / "stdin.txt"), "::/stdin.txt"], check=True)
    (directory / "crate-input.json").write_text(
        r'{"name":"MantOS","numbers":[1,2,3]}', encoding="utf-8"
    )
    subprocess.run(
        ["mcopy", "-o", "-i", f"{stick}@@4096", str(directory / "crate-input.json"), "::/std-crate-input.json"],
        check=True,
    )

    def session(user):
        user.expect("cat < /usb/stdhello > /tmp/stdhello", "")
        user.expect("cat < /usb/stdhello-panic > /tmp/stdhello-panic", "")
        user.expect("cat < /usb/stdtest > /tmp/stdtest", "")
        user.expect("cat < /usb/stdin.txt > /tmp/stdin.txt", "")
        user.expect("/tmp/stdhello alpha beta alpha", 'Hello from std: {"alpha": 2, "beta": 1}\r\nsum 385\r\n')
        user.expect("cat /usb/stdin.txt | /tmp/stdtest read-stdin", "Hello from std: {}\r\nsum 385\r\nstdin terminal\r\n")
        output = user.command("/tmp/stdtest time-test")
        assert "time sleep-ok wall-" in output and ("wall-ok" in output or "wall-unknown" in output), output
        print(output)
        user.expect("/tmp/stdtest env-test", "Hello from std: {}\r\nsum 385\r\nenv var-ok cwd-ok 1\r\n")
        user.expect("/tmp/stdtest files-test", "Hello from std: {}\r\nsum 385\r\nfiles ok\r\n")
        user.expect("/tmp/stdtest folder-test", "folder ok 3\r\n")
        user.expect("/tmp/stdtest relative-path-test", "relative paths ok\r\n")
        for name, (command, expected) in crate_programs.items():
            user.expect(f"cat < /usb/{name} > /tmp/{name}", "")
            if name == "scoped_io":
                with arm_udp_peer(user) as (port, _):
                    peer = socket.inet_ntoa(check_system.NEIGHBOR)
                    user.expect(f"{command} {peer}:{port}", "live I/O ok\r\n" + expected)
            else:
                user.expect(command, expected)
            if name == "pico_args_example":
                output = user.command("/tmp/pico_args_example")
                print(output)
                require_panic_exit(output, "panicked at", 1)
            user.expect(f"rm /tmp/{name}", "")
        output = user.command("/tmp/stdtest process-test")
        assert "process ok" in output, output
        print(output)
        user.expect("/tmp/stdtest timeout-test", "timeouts ok\r\n")
        output = user.command("/tmp/stdtest upstream-test")
        print(output)
        upstream.verify(output)
        user.expect("/tmp/stdtest hashmap-test", "hashmap ok\r\n")
        print("hashmap ok")
        check_arm_network(user, check_system)
        user.expect("/tmp/stdtest thread-test", "threads ok\r\n")
        user.expect("/tmp/stdtest stack-growth-test", "stack growth ok\r\n")
        user.expect("/tmp/stdtest thread-stress-test", "thread stress ok\r\n")
        user.expect("/tmp/stdtest sync-test", "sync ok\r\n")
        user.expect("/tmp/stdtest thread-exit-test", "thread exit ok\r\n")
        for test, expected in (
            ("catch-unwind-test", "catch unwind ok"),
            ("thread-panic-join-test", "thread panic join ok"),
            ("uncaught-thread-panic-test", "uncaught thread panic survived"),
        ):
            output = user.command(f"/tmp/stdtest {test}")
            assert expected in output, output
        output = user.command("/tmp/stdhello-panic")
        print(output)
        require_panic_exit(output, "stdhello panic", 101)

    user = StickUser(directory, session)
    user.thread.start()
    user.machine = System(args.qemu, args.image, device_tree(), directory, user, storage=stick)
    try:
        user.thread.join(300)
        assert not user.thread.is_alive(), "the ARM session did not end"
        assert user.error is None, user.error
        print("PASS: ARMv6 stdhello through emulated Pi telnet and USB stick")
    finally:
        user.machine.process.kill()
        user.machine.process.wait()


if __name__ == "__main__":
    main()
