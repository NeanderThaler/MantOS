#!/usr/bin/env python3
"""Run the stdhello and panic binaries in a disposable PC QEMU disk."""

import argparse
from contextlib import contextmanager
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools"))
sys.path.insert(0, str(ROOT / "tools/qemu"))
sys.path.insert(0, str(ROOT / "tools/checks/arm"))
from std.network import check_pc_dns  # noqa: E402
from std import upstream  # noqa: E402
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


def require_panic_exit(output, diagnostic, status):
    lines = output.splitlines()
    if (diagnostic not in output
            or f"Program ended with status {status}" not in lines
            or "Program stopped by a fault" in lines):
        raise RuntimeError(f"expected panic {diagnostic!r} and exit status {status}: {output!r}")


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
            # Creating and listing 100 files takes about 35 s on the emulated disk.
            return _telnet(port, 90, PASSWORD)
        except (OSError, RuntimeError):
            if time.monotonic() >= deadline:
                raise
            time.sleep(0.5)


def serve_http(listener, errors):
    try:
        connection, _ = listener.accept()
        with connection:
            connection.settimeout(10)
            request = b""
            while b"\r\n\r\n" not in request:
                request += connection.recv(4096)
            body = b"x" * (200 * 1024)
            connection.sendall(
                b"HTTP/1.0 200 OK\r\nContent-Length: "
                + str(len(body)).encode()
                + b"\r\n\r\n"
                + body
            )
    except Exception as error:
        errors.append(error)
    finally:
        listener.close()


def serve_udp(sock, errors):
    try:
        sock.settimeout(15)
        payload, address = sock.recvfrom(64)
        if payload != b"ping":
            raise RuntimeError(f"unexpected UDP payload: {payload!r}")
        sock.sendto(b"pong", address)
    except Exception as error:
        errors.append(error)


@contextmanager
def udp_peer():
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
        sock.bind(("127.0.0.1", 0))
        errors = []
        thread = threading.Thread(target=serve_udp, args=(sock, errors), daemon=True)
        thread.start()
        yield sock.getsockname()[1]
        thread.join(16)
        if thread.is_alive() or errors:
            raise RuntimeError(f"UDP peer failed: {errors}")


def connect_listener(port, errors):
    try:
        deadline = time.monotonic() + 20
        while True:
            try:
                connection = socket.create_connection(("127.0.0.1", port), 2)
                break
            except OSError:
                if time.monotonic() >= deadline:
                    raise
                time.sleep(0.1)
        with connection:
            connection.settimeout(10)
            connection.sendall(b"GET / HTTP/1.0\r\n\r\n")
            response = b""
            while True:
                part = connection.recv(4096)
                if not part:
                    break
                response += part
        assert response.endswith(b"hello"), response
    except Exception as error:
        errors.append(error)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=ROOT)
    parser.add_argument("--disk", type=Path, default=Path.home() / ".cache/mantos-qa/disk.img")
    parser.add_argument("--kernel", type=Path)
    parser.add_argument("--program", type=Path)
    parser.add_argument("--panic-program", type=Path)
    parser.add_argument("--test-program", type=Path)
    parser.add_argument("--crate-dir", type=Path)
    parser.add_argument("--run-dir", type=Path)
    args = parser.parse_args()
    root = args.root.resolve()
    sys.path.insert(0, str(root / "tools"))
    cache = Path.home() / ".cache/mantos-qa/std"
    program = args.program or cache / "bin/x86_64-unknown-mantos/stdhello"
    panic_program = args.panic_program or cache / "bin/x86_64-unknown-mantos/stdhello-panic"
    test_program = args.test_program or cache / "bin/x86_64-unknown-mantos/stdtest"
    crate_dir = args.crate_dir or cache / "crates-bin/x86_64-unknown-mantos"
    kernel = args.kernel or root / "kernel/x64/kernel64.bin"
    run_dir = args.run_dir or cache / "check-pc"
    run_dir.mkdir(parents=True, exist_ok=True)
    disk = _prepare_x86_disk(args.disk, kernel, run_dir)
    for folder in ("::/MantOS", "::/MantOS/conf"):
        subprocess.run(["mmd", "-D", "s", "-i", f"{disk}@@1048576", folder],
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    _mcopy(disk, str(test_program), "::/bin/stdtest")
    check_pc_dns(disk, run_dir)
    network = run_dir / "network.yml"
    network.write_text(
        "address: dhcp\nfallback: 10.0.2.15/24\n"
        "gateway: 10.0.2.2\ndns: 10.0.2.3\ntime: 10.0.2.2\n"
    )
    _mcopy(disk, str(network), "::/MantOS/conf/network.yml")
    http_listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    http_listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    http_listener.bind(("127.0.0.1", 0))
    http_listener.listen(1)
    http_port = http_listener.getsockname()[1]
    http_errors = []
    http_thread = threading.Thread(target=serve_http, args=(http_listener, http_errors), daemon=True)
    http_thread.start()
    listener_port = _free_port()
    while listener_port == http_port:
        listener_port = _free_port()
    startup = run_dir / "startup.yml"
    startup.write_text(
        "programs:\n  - /bin/telnetd\n  - /bin/stdtest " + "x" * 600 + "\n"
    )
    _mcopy(disk, str(startup), "::/MantOS/conf/startup.yml")
    _mcopy(disk, str(_password_file(run_dir, PASSWORD)), "::/MantOS/conf/password.yml")
    _mcopy(disk, str(program), "::/bin/stdhello")
    _mcopy(disk, str(panic_program), "::/bin/stdhello-panic")
    crate_programs = {
        "lexopt_memchr": b"lexopt l 2",
        "serde_json_example": b"serde_json MantOS 3",
        "scoped_io": b"scoped I/O ok 3",
        "regex_example": b"regex true",
        "pico_args_example": b"pico-args MantOS",
    }
    for name in crate_programs:
        source = crate_dir / name
        if source.is_file():
            _mcopy(disk, str(source), f"::/bin/{name}")
    stdin_file = run_dir / "stdin.txt"
    stdin_file.write_bytes(b"terminal\n")
    _mcopy(disk, str(stdin_file), "::/stdin.txt")
    crate_input = run_dir / "crate-input.json"
    crate_input.write_text(r'{"name":"MantOS","numbers":[1,2,3]}', encoding="utf-8")
    _mcopy(disk, str(crate_input), "::/crate-input.json")
    msh = root / "programs/msh/target/x86_64-unknown-none/release/msh"
    if msh.is_file():
        _mcopy(disk, str(msh), "::/bin/msh")
    telnetd = root / "programs/telnetd/target/x86_64-unknown-none/release/telnetd"
    if telnetd.is_file():
        _mcopy(disk, str(telnetd), "::/bin/telnetd")
    port = _free_port()
    telnet_port = _free_port()
    serial = run_dir / "serial.log"
    qemu_command = _qemu_command(
        "qemu-system-x86_64", serial, disk, port, telnet_port, listener_port
    )
    qemu_command = [item.replace("restrict=on", "restrict=off") for item in qemu_command]
    process = subprocess.Popen(
        qemu_command,
        stdin=subprocess.PIPE,
        stdout=subprocess.DEVNULL,
    )
    try:
        wait_serial(serial, process, b"telnetd: listening")
        wait_serial(serial, process, b"long-arg 600")
        wait_serial(serial, process, b"DHCP: lease acquired")
        with connect(telnet_port) as client:
            client.sendall(b"/bin/stdtest read-long-result\r\n")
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
            client.sendall(b"cat /stdin.txt | /bin/stdtest read-stdin\r\n")
            output = _read_until(client, b"msh> ")
            print(output.decode("utf-8", "replace"))
            if b"stdin terminal" not in output:
                raise RuntimeError(f"stdin pipe missing: {output!r}")
            client.sendall(b"/bin/stdtest time-test\r\n")
            output = _read_until(client, b"msh> ")
            print(output.decode("utf-8", "replace"))
            if b"time sleep-ok wall-ok" not in output:
                raise RuntimeError(f"time support missing: {output!r}")
            client.sendall(b"/bin/stdtest env-test\r\n")
            output = _read_until(client, b"msh> ")
            print(output.decode("utf-8", "replace"))
            if b"env var-ok cwd-ok " not in output:
                raise RuntimeError(f"environment support missing: {output!r}")
            client.sendall(b"/bin/stdtest files-test\r\n")
            output = _read_until(client, b"msh> ")
            print(output.decode("utf-8", "replace"))
            if b"files ok" not in output:
                raise RuntimeError(f"file support missing: {output!r}")
            client.sendall(b"/bin/stdtest folder-test\r\n")
            output = _read_until(client, b"msh> ")
            print(output.decode("utf-8", "replace"))
            if b"folder ok 100" not in output:
                raise RuntimeError(f"folder test failed: {output!r}")
            client.sendall(b"/bin/stdtest relative-path-test\r\n")
            output = _read_until(client, b"msh> ")
            print(output.decode("utf-8", "replace"))
            if b"relative paths ok" not in output:
                raise RuntimeError(f"relative path test failed: {output!r}")
            client.sendall(b"stdtest show-exe\r\n")
            output = _read_until(client, b"msh> ")
            print(output.decode("utf-8", "replace"))
            if b"exe=/bin/stdtest" not in output:
                raise RuntimeError(f"PATH current_exe test failed: {output!r}")
            crate_commands = {
                "lexopt_memchr": "/bin/lexopt_memchr l hello",
                "serde_json_example": "/bin/serde_json_example /crate-input.json",
                "scoped_io": "/bin/scoped_io /crate-input.json",
                "regex_example": "/bin/regex_example",
                "pico_args_example": "/bin/pico_args_example --name MantOS",
            }
            for name, expected in crate_programs.items():
                if not (crate_dir / name).is_file():
                    continue
                command = crate_commands[name]
                if name == "scoped_io":
                    with udp_peer() as port:
                        client.sendall(f"{command} 10.0.2.2:{port}\r\n".encode())
                        output = _read_until(client, b"msh> ")
                    if b"live I/O ok" not in output:
                        raise RuntimeError(f"missing live UDP exchange: {output!r}")
                else:
                    client.sendall((command + "\r\n").encode())
                    output = _read_until(client, b"msh> ")
                print(output.decode("utf-8", "replace"))
                if expected not in output:
                    raise RuntimeError(f"crate example {name} failed: {output!r}")
                if name == "pico_args_example":
                    client.sendall(b"/bin/pico_args_example\r\n")
                    panic = _read_until(client, b"msh> ").decode("utf-8", "replace")
                    print(panic)
                    require_panic_exit(panic, "panicked at", 1)
            client.sendall(b"/bin/stdtest process-test\r\n")
            output = _read_until(client, b"msh> ")
            print(output.decode("utf-8", "replace"))
            if b"process ok" not in output:
                raise RuntimeError(f"process test failed: {output!r}")
            client.sendall(b"/bin/stdtest upstream-test\r\n")
            output = _read_until(client, b"msh> ").decode("utf-8", "replace")
            print(output)
            upstream.verify(output)
            client.sendall(b"/bin/stdtest hashmap-test\r\n")
            output = _read_until(client, b"msh> ")
            if b"hashmap ok" not in output.splitlines():
                raise RuntimeError(f"HashMap test failed: {output!r}")
            print("hashmap ok")
            client.sendall(b"/bin/stdtest thread-test\r\n")
            output = _read_until(client, b"msh> ")
            print(output.decode("utf-8", "replace"))
            if b"threads ok" not in output:
                raise RuntimeError(f"thread test failed: {output!r}")
            client.sendall(b"/bin/stdtest stack-growth-test\r\n")
            output = _read_until(client, b"msh> ")
            print(output.decode("utf-8", "replace"))
            if b"stack growth ok" not in output:
                raise RuntimeError(f"stack growth test failed: {output!r}")
            client.sendall(b"/bin/stdtest thread-stress-test\r\n")
            output = _read_until(client, b"msh> ")
            print(output.decode("utf-8", "replace"))
            if b"thread stress ok" not in output:
                raise RuntimeError(f"thread stress test failed: {output!r}")
            client.sendall(b"/bin/stdtest sync-test\r\n")
            output = _read_until(client, b"msh> ")
            print(output.decode("utf-8", "replace"))
            if b"sync ok" not in output:
                raise RuntimeError(f"sync test failed: {output!r}")
            client.sendall(b"/bin/stdtest thread-exit-test\r\n")
            output = _read_until(client, b"msh> ")
            print(output.decode("utf-8", "replace"))
            if b"thread exit ok" not in output:
                raise RuntimeError(f"thread exit test failed: {output!r}")
            for command, expected in (
                (b"catch-unwind-test", b"catch unwind ok"),
                (b"thread-panic-join-test", b"thread panic join ok"),
                (b"uncaught-thread-panic-test", b"uncaught thread panic survived"),
            ):
                client.sendall(b"/bin/stdtest " + command + b"\r\n")
                output = _read_until(client, b"msh> ")
                print(output.decode("utf-8", "replace"))
                if expected not in output:
                    raise RuntimeError(f"unwind test {command!r} failed: {output!r}")
            client.sendall(f"/bin/stdtest http-test {http_port}\r\n".encode())
            output = _read_until(client, b"msh> ")
            print(output.decode("utf-8", "replace"))
            if b"http ok 204800" not in output:
                raise RuntimeError(f"HTTP test failed: {output!r}")
            http_thread.join(20)
            assert not http_thread.is_alive() and not http_errors, http_errors
            listener_errors = []
            listener_thread = threading.Thread(
                target=connect_listener, args=(listener_port, listener_errors), daemon=True
            )
            listener_thread.start()
            client.sendall(b"/bin/stdtest listen-test\r\n")
            output = _read_until(client, b"msh> ")
            print(output.decode("utf-8", "replace"))
            if b"listen ok" not in output:
                raise RuntimeError(f"listener test failed: {output!r}")
            listener_thread.join(20)
            assert not listener_thread.is_alive() and not listener_errors, listener_errors
            with udp_peer() as port:
                client.sendall(f"/bin/stdtest udp-test {port}\r\n".encode())
                output = _read_until(client, b"msh> ")
            print(output.decode("utf-8", "replace"))
            if b"udp ok" not in output:
                raise RuntimeError(f"UDP test failed: {output!r}")
            client.sendall(b"/bin/stdtest timeout-test\r\n")
            output = _read_until(client, b"msh> ")
            print(output.decode("utf-8", "replace"))
            if b"timeouts ok" not in output:
                raise RuntimeError(f"timeout validation failed: {output!r}")
            client.sendall(b"/bin/stdhello-panic\r\n")
            panic = _read_until(client, b"msh> ").decode("utf-8", "replace")
            print(panic)
            require_panic_exit(panic, "stdhello panic", 101)
    finally:
        http_listener.close()
        try:
            _monitor(process, "quit")
        except (OSError, BrokenPipeError):
            pass
        _stop_process(process)


if __name__ == "__main__":
    main()
