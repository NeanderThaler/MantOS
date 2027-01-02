#!/usr/bin/env python3
"""Check in QEMU that MantOS survives faulting and killed programs, idle
network clients, and a warm reset.

Usage: python3 tools/qemu/qemu_regression.py --disk mantoshdd.img --kernel kernel/x64/kernel64.bin

The disk needs current programs. It is copied first
and never modified.
"""

import argparse
import base64
import os
from pathlib import Path
import re
import secrets
import shutil
import socket
import subprocess
import sys
import tempfile
import time

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "misc"))
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "build"))
import common
from conformance import PROMPT, _prepare_x86_disk, _stop_process, _wait_serial

# The default keyboard layout is German, where Shift+7 types a slash.
KEYS = {"/": "shift-7", " ": "spc", "\n": "ret"}
RELOAD_SERIAL_MARKER = b"(started by reload)"
RESTART_SERIAL_MARKER = b"boot: memory checkpoint"
PASSWORD = b""
OLD_PASSWORD = b""
NEW_PASSWORD = b""
MCOPY = "mcopy"


def _monitor(process, command):
    process.stdin.write(command.encode("ascii") + b"\n")
    process.stdin.flush()


def _type(process, text):
    for character in text:
        _monitor(process, f"sendkey {KEYS.get(character, character)} 50")
        time.sleep(0.1)


def _free_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def _check_web_server(port, description):
    """Require every request to succeed at the first attempt.

    A listener left behind by a killed server swallows one request and then
    recovers, so retrying would hide the leak.
    """
    for number in range(1, 4):
        time.sleep(0.5)
        try:
            with socket.create_connection(("127.0.0.1", port), 5) as client:
                client.settimeout(5)
                client.sendall(b"GET / HTTP/1.1\r\n\r\n")
                reply = client.recv(15)
        except OSError as error:
            reply = type(error).__name__
        if reply != b"HTTP/1.1 200 OK":
            raise RuntimeError(f"{description}: request {number} got {reply!r}")


def _remaining(deadline):
    remaining = deadline - time.monotonic()
    if remaining <= 0:
        raise TimeoutError("deadline expired")
    return remaining


def _telnet(port, timeout, password=None, connect_timeout=5, deadline=None):
    if deadline is not None:
        remaining = _remaining(deadline)
        connect_timeout = min(connect_timeout, remaining)
        timeout = min(timeout, remaining)
    client = socket.create_connection(("127.0.0.1", port), connect_timeout)
    try:
        client.settimeout(timeout)
        _read_until(client, b"Password: ", deadline=deadline)
        if deadline is not None:
            client.settimeout(_remaining(deadline))
        client.sendall((PASSWORD if password is None else password) + b"\r\n")
        _read_until(client, b"msh> ", deadline=deadline)
        if deadline is not None:
            client.settimeout(_remaining(deadline))
        return client
    except (OSError, RuntimeError, ValueError):
        client.close()
        raise


def _login_fails(port, password):
    client = socket.create_connection(("127.0.0.1", port), 5)
    client.settimeout(5)
    try:
        _read_until(client, b"Password: ")
        client.sendall(password + b"\r\n")
        data = _read_until(client, b"Password: ")
        if b"msh> " in data:
            raise RuntimeError("wrong password opened a shell")
    finally:
        client.close()


def _mcopy(disk, source, destination):
    subprocess.run([MCOPY, "-o", "-i", f"{disk}@@1048576", source, destination], check=True)


def _password_file(directory, password):
    path = directory / "password.yml"
    path.write_bytes(common.password_yml(password).encode())
    return path


def _read_until(client, needle, deadline=None):
    data = b""
    while needle not in data:
        if deadline is not None:
            client.settimeout(_remaining(deadline))
        try:
            received = client.recv(4096)
        except OSError as error:
            raise RuntimeError(f"read before {needle!r} stopped with {data!r}") from error
        if not received:
            raise RuntimeError(f"connection closed before {needle!r}: {data!r}")
        data += received
    return data


def _check_log(telnet_port):
    with _telnet(telnet_port, 10) as client:
        client.sendall(b"log\r\n")
        output = _read_until(client, b"msh> ")
    if b"webserver: listening" not in output:
        raise RuntimeError(f"the kernel log does not contain the web server start: {output!r}")
    if not re.search(rb"\[\s*\d+\.\d{2}\] ", output):
        raise RuntimeError(f"the kernel log has no stored timestamp: {output!r}")
    for password in (PASSWORD, OLD_PASSWORD, NEW_PASSWORD, b"definitely-wrong", b"wrong-password"):
        encoded = base64.b64encode(b"mantos:" + password)
        if password in output or encoded in output:
            raise RuntimeError("a password reached the kernel log")
    print("PASS: the shell reads timestamped kernel log text over telnet without passwords")


def _check_file_server(port, password, old_password=None):
    cases = [(None, 401), (b"wrong-password", 401), (password, 200)]
    if old_password is not None:
        cases.append((old_password, 401))
    for credentials, expected in cases:
        with socket.create_connection(("127.0.0.1", port), 5) as client:
            client.settimeout(10)
            authorization = b""
            if credentials is not None:
                token = base64.b64encode(b"mantos:" + credentials)
                authorization = b"Authorization: Basic " + token + b"\r\n"
            client.sendall(b"GET / HTTP/1.1\r\nHost: mantos\r\n" + authorization + b"\r\n")
            reply = client.recv(4096)
            if not reply.startswith(f"HTTP/1.1 {expected} ".encode()):
                raise RuntimeError(f"fileserver returned {reply!r}, expected {expected}")


def _check_ping_interrupt(telnet_port):
    with _telnet(telnet_port, 20) as client:
        client.sendall(b"ping -c 0 10.0.2.15\r\n")
        output = _read_until(client, b"Reply from ")
        client.sendall(b"\x03")
        output += _read_until(client, b"msh> ")
        if b"Summary:" not in output or b"^C" not in output:
            raise RuntimeError(f"ping did not print its summary after Ctrl+C: {output!r}")
        print(output.decode("utf-8", "replace"))
    print("PASS: ping prints its summary after Ctrl+C over telnet")


def _check_threads(telnet_port):
    with _telnet(telnet_port, 120) as client:
        for count in (8, 200):
            client.sendall(f"worker threads {count}\r\n".encode())
            output = _read_until(client, b"msh> ")
            if b"threads-ok" not in output or b"threads-failed" in output:
                raise RuntimeError(output.decode("utf-8", "replace"))
            print(f"PASS: {count} threads share memory and join exactly")
        client.sendall(b"worker race\r\n")
        output = _read_until(client, b"msh> ")
        if b"race-ok" not in output or b"race-failed" in output:
            raise RuntimeError(output.decode("utf-8", "replace"))
        print("PASS: 1 MiB file buffers survive concurrent unmap and remap")
        for command, expected in (
            (b"worker pipe", b"pipe-threads-ok"),
            (b"worker wait-threads", b"wait-threads-ok"),
            (b"worker message-threads", b"message-threads-ok"),
            (b"worker udp-threads", b"udp-threads-ok"),
        ):
            client.sendall(command + b"\r\n")
            output = _read_until(client, b"msh> ")
            if expected not in output:
                raise RuntimeError(output.decode("utf-8", "replace"))
        print("PASS: pipe readers and child waiters work in the same program")


def _check_thread_ends(telnet_port):
    with _telnet(telnet_port, 30) as client:
        for command, expected in (
            (b"threads-fault", b"Program stopped by a fault"),
            (b"stack-overflow", b"Program stopped by a fault"),
            (b"threads-exit", b"Program ended with status 7"),
        ):
            client.sendall(b"worker " + command + b"\r\n")
            output = _read_until(client, b"msh> ")
            if expected not in output:
                raise RuntimeError(output.decode("utf-8", "replace"))
            print(f"PASS: worker {command.decode()} ends the whole program")


def _check_clock(telnet_port):
    with _telnet(telnet_port, 45) as client:
        client.sendall(b"date\r\n")
        output = _read_until(client, b"msh> ")
        match = re.search(
            rb"(\d{4})-(\d{2})-(\d{2}) (\d{2}):(\d{2}):(\d{2}) UTC", output
        )
        if not match:
            raise RuntimeError(f"date did not print UTC time: {output!r}")
        import datetime
        values = [int(value) for value in match.groups()]
        shown = datetime.datetime(*values, tzinfo=datetime.timezone.utc).timestamp()
        if abs(time.time() - shown) > 120:
            raise RuntimeError(f"date is more than two minutes away: {output!r}")
        client.sendall(b"ping -c 1 10.0.2.15\r\n")
        output = _read_until(client, b"msh> ")
        if not re.search(rb"\d+\.\d{2} ms", output) or b"under 10 ms" in output:
            raise RuntimeError(f"ping did not print decimal milliseconds: {output!r}")
        client.sendall(b"worker clock 30\r\n")
        host_start = time.monotonic()
        output = _read_until(client, b"msh> ")
        host_elapsed = time.monotonic() - host_start
        match = re.search(
            rb"clock-us=(\d+) ticks=(\d+) step-us=(\d+) read-ns=(\d+) backwards=(\d+)",
            output)
        if not match:
            raise RuntimeError(f"clock comparison did not print both clocks: {output!r}")
        clock_seconds = int(match.group(1)) / 1_000_000
        tick_seconds = int(match.group(2)) / 100
        if abs(clock_seconds - host_elapsed) > 2 or abs(clock_seconds - tick_seconds) > 2:
            raise RuntimeError(
                f"clock mismatch: guest={clock_seconds:.3f}s host={host_elapsed:.3f}s "
                f"ticks={tick_seconds:.3f}s"
            )
        # A clock which counts ticks would step by 10000 us. Even a loaded
        # emulator reads it twice within a millisecond once in 10000 tries.
        step, read_ns, backwards = (int(match.group(i)) for i in (3, 4, 5))
        if not 1 <= step <= 1000 or backwards:
            raise RuntimeError(f"clock is too coarse or goes backwards: {output!r}")
        print(
            f"PASS: 30 s clock={clock_seconds:.3f}s host={host_elapsed:.3f}s "
            f"ticks={tick_seconds:.3f}s, step {step} us, read {read_ns} ns"
        )
    print("PASS: date is within two minutes of UTC and ping prints decimals")


def _check_file_write(telnet_port):
    """The clock must go on while a large file is written."""
    with _telnet(telnet_port, 60) as client:
        client.sendall(b"worker write\r\n")
        output = _read_until(client, b"\r\nmsh> ")
    match = re.search(rb"write-ticks=(\d+)", output)
    if not match or int(match.group(1)) < 5:
        raise RuntimeError(f"the clock stood still during a large write: {output!r}")
    print(f"PASS: {match.group(1).decode()} clock ticks while a file of 4 MB was written")


def _check_idle_clients(web_port, telnet_port):
    """Hold connections open and require that other clients are still served."""
    idle = [socket.create_connection(("127.0.0.1", web_port), 5) for _ in range(3)]
    try:
        _check_web_server(web_port, "with three idle clients")
        idle[0].settimeout(20)
        if idle[0].recv(1):
            raise RuntimeError("an idle web client received data")
    finally:
        for client in idle:
            client.close()
    # The first session waits for a process that does not end.
    with _telnet(telnet_port, 10) as waiting, _telnet(telnet_port, 10) as other:
        waiting.sendall(b"wait 1\r\n")
        time.sleep(0.5)
        other.sendall(b"pwd\r\n")
        _read_until(other, b"\r\n/\r\nmsh> ")
        # The output of a program arrives here, and Ctrl+C ends one.
        other.sendall(b"/bin/hello\r\n")
        _read_until(other, b"Hello from MantOS!\r\nmsh> ")
        other.sendall(b"worker overflow\r\n")
        output = _read_until(other, b"\r\nmsh> ")
        if b"Program stopped by a fault" not in output:
            raise RuntimeError(f"stack overflow was not reported: {output!r}")
        other.sendall(b"pwd\r\n")
        _read_until(other, b"\r\n/\r\nmsh> ")
        other.sendall(b"load 1 60\r\n")
        time.sleep(1)
        other.sendall(b"\x03")
        _read_until(other, b"^C\r\nmsh> ")
        # Programs request, fill, check and return memory.
        other.sendall(b"demo worker 1 3 1000000\r\n")
        output = _read_until(other, b"\r\nmsh> ")
        if b"error" in output:
            raise RuntimeError(f"the memory check failed: {output!r}")
        other.sendall(b"worker heap 7 100\r\n")
        output = _read_until(other, b"\r\nmsh> ")
        if b"heap ok bytes=" not in output:
            raise RuntimeError(f"the heap check failed: {output!r}")
        for _ in range(2):
            other.sendall(b"worker pack 1048576\r\n")
            output = _read_until(other, b"\r\nmsh> ")
            if b"pack ok 1048576 -> " not in output:
                raise RuntimeError(f"the alloc crate check failed: {output!r}")
        other.sendall(b"messages test\r\n")
        output = _read_until(other, b"\r\nmsh> ")
        if b"messages-test ok" not in output:
            raise RuntimeError(f"the message crash/shared check failed: {output!r}")
        print(output.decode("utf-8", "replace"))
        other.sendall(b"messages speed\r\n")
        output = _read_until(other, b"\r\nmsh> ")
        for label in (b"small-average=", b"4k-average=", b"1m-shared-total="):
            if label not in output:
                raise RuntimeError(f"missing message measurement {label!r}: {output!r}")
        print(output.decode("utf-8", "replace"))
        other.sendall(b"exit\r\n")
        while other.recv(4096):
            pass
    _check_many_programs(telnet_port)
    _check_memory_files(telnet_port)
    # Closing a connection ends its shell.
    with _telnet(telnet_port, 10) as client:
        client.sendall(b"ps\r\n")
        shells = _read_until(client, b"msh> ").count(b" msh\r\n")
        if shells != 1:
            raise RuntimeError(f"{shells} shells are running for one client")


def _check_pipes(telnet_port):
    def command(shell, text):
        shell.sendall(text.encode() + b"\r\n")
        return _read_until(shell, b"msh> ")

    def memory(shell):
        shell.sendall(b"top\r\n")
        output = _read_until(shell, b"top> ")
        shell.sendall(b"quit\r\n")
        _read_until(shell, b"msh> ")
        return int(re.search(rb"Mem pool: (\d+)", output)[1])

    with _telnet(telnet_port, 90) as shell:
        output = command(shell, "ls | grep txt")
        if b"hello.txt" not in output.lower() or b"bin/" in output.lower():
            raise RuntimeError(f"ls | grep txt failed: {output!r}")
        command(shell, "cp /bin/hello /tmp/source")
        command(shell, "cat /tmp/source > /tmp/a.txt")
        command(shell, "cat /tmp/a.txt >> /tmp/a.txt")
        output = command(shell, "cat < /tmp/a.txt")
        if output.count(b"Hello from MantOS!") != 2:
            raise RuntimeError(f"file redirection round trip failed: {output!r}")
        output = command(shell, "cat /tmp/missing > /tmp/error.txt")
        if b"Could not read file" not in output:
            raise RuntimeError(f"missing-file diagnostic did not reach the terminal: {output!r}")
        output = command(shell, "cat /tmp/error.txt")
        if b"Could not read file" in output:
            raise RuntimeError(f"missing-file diagnostic leaked into redirected output: {output!r}")
        output = command(shell, "ls /missing | grep x > /tmp/ls-error.txt")
        if b"Could not list directory" not in output:
            raise RuntimeError(f"pipeline diagnostic did not reach the terminal: {output!r}")
        output = command(shell, "cat /tmp/ls-error.txt")
        if b"Could not list directory" in output:
            raise RuntimeError(f"pipeline diagnostic leaked into redirected output: {output!r}")
        command(shell, "worker write-keep")
        checksum = 0x811C9DC5
        for _ in range(1024 * 1024):
            checksum = ((checksum ^ 37) * 0x01000193) & 0xFFFFFFFF
        command(shell, "cat < /tmp/large.bin | cat > /tmp/copy.bin")
        output = command(shell, f"worker verify /tmp/copy.bin 1048576 {checksum}")
        if b"verify-ok" not in output:
            raise RuntimeError(f"large pipeline checksum failed: {output!r}")
        command(shell, "cp /tmp/large.bin /tmp/cp.bin")
        output = command(shell, f"worker verify /tmp/cp.bin 1048576 {checksum}")
        if b"verify-ok" not in output:
            raise RuntimeError(f"large cp checksum failed: {output!r}")
        output = command(shell, "cp /tmp/cp.bin /TMP/../tmp/CP.bin")
        if b"same file" not in output:
            raise RuntimeError(f"cp of a file to itself was not refused: {output!r}")
        output = command(shell, f"worker verify /tmp/cp.bin 1048576 {checksum}")
        if b"verify-ok" not in output:
            raise RuntimeError(f"cp of a file to itself damaged it: {output!r}")
        output = command(shell, "cat < /tmp/large.bin | grep x")
        if b"grep: line is too long" not in output:
            raise RuntimeError(f"early reader did not end the pipeline: {output!r}")
        before = memory(shell)
        for _ in range(50):
            command(shell, "ls|grep txt")
        after = memory(shell)
        # One page lost by each pipeline would be 200 KiB.
        if after > before + 64:
            raise RuntimeError(f"pipelines leaked memory: {before} != {after}")
        shell.sendall(b"ps\r\n")
        processes = _read_until(shell, b"msh> ")
        if b" load\r\n" in processes or processes.count(b" msh\r\n") != 1:
            raise RuntimeError(f"pipelines left processes: {processes!r}")
        shell.sendall(b"load 1 100 | cat\r\n")
        time.sleep(0.2)
        shell.sendall(b"\x03")
        output = _read_until(shell, b"msh> ")
        if b"^C" not in output:
            raise RuntimeError(f"Ctrl+C did not end the pipeline: {output!r}")
        shell.sendall(b"ps\r\n")
        processes = _read_until(shell, b"msh> ")
        if b" load\r\n" in processes or processes.count(b" msh\r\n") != 1:
            raise RuntimeError(f"Ctrl+C left pipeline processes: {processes!r}")
        for path in ("/tmp/source", "/tmp/a.txt", "/tmp/error.txt", "/tmp/ls-error.txt", "/tmp/large.bin", "/tmp/copy.bin", "/tmp/cp.bin"):
            command(shell, f"rm {path}")
    print("PASS: pipes, large checksum, redirection, early reader, Ctrl+C, and 50 pipelines")


def _check_memory_files(telnet_port):
    with _telnet(telnet_port, 10) as shell:
        shell.sendall(b"cp /bin/hello /tmp/hello\r\n")
        _read_until(shell, b"msh> ")
        shell.sendall(b"/tmp/hello\r\n")
        output = _read_until(shell, b"msh> ")
        if b"Hello from MantOS!" not in output:
            raise RuntimeError(f"could not run a file from /tmp: {output!r}")
        shell.sendall(b"rm /tmp/hello\r\n")
        _read_until(shell, b"msh> ")
        shell.sendall(b"/tmp/hello\r\n")
        output = _read_until(shell, b"msh> ")
        if b"Executable not found" not in output:
            raise RuntimeError(f"deleted /tmp file still runs: {output!r}")


def _check_many_programs(telnet_port, count=300):
    """Run far more programs than the kernel has memory reserved for, twice.
    All of them end with their connection, and all memory comes back."""
    used = []
    for _ in range(2):
        with _telnet(telnet_port, 60) as shell:
            for _ in range(count):
                shell.sendall(b"spawn load 1 600\r\n")
                output = _read_until(shell, b"\r\nmsh> ")
                if b"pid=" not in output:
                    raise RuntimeError(f"could not start one more program: {output!r}")
            shell.sendall(b"ps\r\n")
            running = _read_until(shell, b"\r\nmsh> ").count(b" load\r\n")
            if running != count:
                raise RuntimeError(f"only {running} of {count} programs are listed")
        time.sleep(2)
        with _telnet(telnet_port, 20) as shell:
            shell.sendall(b"ps\r\n")
            if b" load\r\n" in _read_until(shell, b"\r\nmsh> "):
                raise RuntimeError("programs outlived their terminal")
            shell.sendall(b"top\r\n")
            output = _read_until(shell, b"top> ")
            used.append(int(re.search(rb"Mem pool: (\d+)", output)[1]))
            shell.sendall(b"quit\r\n")
            _read_until(shell, b"msh> ")
    # One page lost by each program would be more than 1 MiB. The services themselves
    # do not always hold the same few pages.
    if used[1] > used[0] + 64:
        raise RuntimeError(f"memory was not freed: {used} KiB in use after each round")

def _module_call(shell, request, expected, attempts=12):
    for _ in range(attempts):
        shell.sendall(b"messages module-call " + request + b"\r\n")
        output = _read_until(shell, b"msh> ")
        if expected in output:
            return output
        time.sleep(0.5)
    shell.sendall(b"log\r\n")
    log = _read_until(shell, b"msh> ")
    raise RuntimeError(f"module did not answer {request!r}: {output!r}\n{log.decode('utf-8', 'replace')}")


def _check_modules(telnet_port, web_port):
    with _telnet(telnet_port, 20) as shell:
        _module_call(shell, b"version", b"current")
        for _ in range(30):
            shell.sendall(b"module\r\n")
            output = _read_until(shell, b"msh> ")
            if b"test-module running current" in output and b"missing-module off" in output:
                break
            time.sleep(0.2)
        else:
            raise RuntimeError(f"modules did not start or fail as expected: {output!r}")
        print("MODULE initial:\n" + output.decode("utf-8", "replace"))
        shell.sendall(b"messages module-call crash\r\n")
        _read_until(shell, b"msh> ")
        _module_call(shell, b"version", b"fallback")
        _check_web_server(web_port, "during module crash recovery")
        shell.sendall(b"module replace test-module /bin/testmodule\r\n")
        _read_until(shell, b"msh> ")
        time.sleep(1)
        _module_call(shell, b"version", b"current")
        shell.sendall(b"messages module-call hang\r\n")
        _read_until(shell, b"msh> ")
        _module_call(shell, b"version", b"fallback")
        _check_web_server(web_port, "during module hang recovery")
        shell.sendall(b"messages module-call crash\r\n")
        _read_until(shell, b"msh> ")
        for _ in range(30):
            shell.sendall(b"module\r\n")
            output = _read_until(shell, b"msh> ")
            if b"test-module off" in output:
                break
            time.sleep(0.2)
        else:
            raise RuntimeError(f"module did not turn off after three failures: {output!r}")
        if b"failures=3" not in output:
            raise RuntimeError(f"wrong failure count: {output!r}")
        print("MODULE off after three failures:\n" + output.decode("utf-8", "replace"))
        shell.sendall(b"module start test-module\r\n")
        _read_until(shell, b"msh> ")
        _module_call(shell, b"version", b"current")
        shell.sendall(b"module\r\n")
        output = _read_until(shell, b"msh> ")
        if b"test-module running current" not in output:
            raise RuntimeError(f"module start did not restart current: {output!r}")
        print("MODULE after start:\n" + output.decode("utf-8", "replace"))
        shell.sendall(b"module stop test-module\r\n")
        _read_until(shell, b"msh> ")
        shell.sendall(b"module\r\n")
        output = _read_until(shell, b"msh> ")
        if b"test-module off" not in output:
            raise RuntimeError(f"module stop did not stop it: {output!r}")
        print("MODULE after stop:\n" + output.decode("utf-8", "replace"))
        shell.sendall(b"log\r\n")
        log = _read_until(shell, b"msh> ")
        if b"module test-module" not in log or b"missing-module" not in log:
            raise RuntimeError(f"module failures missing from log: {log!r}")
        print(log.decode("utf-8", "replace"))
    print("PASS: module crash, hang, failed start, fallback, stop, replacement, and web service")


def _memory_used(shell):
    shell.sendall(b"top\r\n")
    output = _read_until(shell, b"top> ")
    shell.sendall(b"quit\r\n")
    _read_until(shell, b"msh> ")
    return int(re.search(rb"Mem pool: (\d+)", output)[1])


def _check_usb_module(qemu, run_dir, disk, port, telnet_port, timeout):
    """A module drives a USB serial adapter, which `devices.yml` gives to it."""
    copy = run_dir / "usb.img"
    shutil.copy(disk, copy)
    for name, text in (("modules.yml", "modules:\n  - test-module\n"),
                       ("devices.yml", "test-module: usb 0403:6001\n")):
        (run_dir / name).write_text(text)
        _mcopy(copy, str(run_dir / name), f"::/MantOS/conf/{name}")
    serial = run_dir / "serial-usb.log"
    # QEMU plugs the adapter in only while its other end is open, so this end
    # listens before QEMU starts.
    server = socket.socket()
    server.bind(("127.0.0.1", 0))
    server.listen(1)
    server.settimeout(timeout)
    adapter = "usb-serial,id=adapter,bus=xhci.0,chardev=line"
    command = _qemu_command(qemu, serial, copy, port, telnet_port) + [
        "-device", "qemu-xhci,id=xhci",
        "-chardev", f"socket,id=line,host=127.0.0.1,port={server.getsockname()[1]}",
        "-device", adapter,
    ]
    process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL)

    def wait(start, needle, description):
        deadline = time.monotonic() + timeout
        while True:
            try:
                return _wait_serial(serial, process, deadline,
                                    lambda data: needle in data[start:], description)
            except OSError:
                if time.monotonic() >= deadline:
                    raise
                time.sleep(0.05)

    try:
        line, _ = server.accept()
        wait(0, b"for module test-module", "the adapter to be given to the module")
        wait(0, b"DHCP: lease acquired", "the network")
        with line, _telnet(telnet_port, 30) as shell:
            line.settimeout(10)

            def ask(request, expected):
                shell.sendall(b"messages module-call " + request + b"\r\n")
                output = _read_until(shell, b"msh> ")
                if expected not in output:
                    raise RuntimeError(f"{request!r} got {output!r}, not {expected!r}")

            def both_ways(text):
                ask(b"usb-send", b"usb sent 16")
                _read_until(line, b"from the module\n")
                ask(b"usb-listen", b"usb listening")
                line.sendall(text + b"\n")
                ask(b"usb-receive", b"usb got " + text)

            def shell_command(command, expected):
                shell.sendall(command + b"\r\n")
                output = _read_until(shell, b"msh> ")
                if expected not in output:
                    raise RuntimeError(f"{command!r} got {output!r}")

            _module_call(shell, b"version", b"current")
            ask(b"usb-open", b"usb open 0403:6001 endpoints 2")
            ask(b"usb-control", b"usb control 2")
            ask(b"usb-refused", b"usb error -1")
            both_ways(b"from the host")
            shell_command(b"/bin/testmodule usb-probe", b"usb probe: error -2")
            print("PASS: a module opens its USB device; bulk and control work; others are refused")

            used = []
            for number in range(8):
                if number == 0:
                    ask(b"crash", b"")
                    _module_call(shell, b"version", b"fallback")
                shell_command(b"module stop test-module", b"")
                shell_command(b"module start test-module", b"")
                _module_call(shell, b"version", b"current")
                ask(b"usb-open", b"usb open 0403:6001")
                both_ways(b"round %d" % number)
                used.append(_memory_used(shell))
            # One leaked page set per round would be 64 KiB and more.
            if used[-1] > used[1] + 64:
                raise RuntimeError(f"restarts leaked memory: {used} KiB in use")
            print("PASS: a killed or stopped module gives its USB device back without leaking")

            ask(b"usb-reset", b"usb reset done")
            both_ways(b"after the reset")
            start = serial.stat().st_size
            _monitor(process, "device_del adapter")
            wait(start, b"was unplugged", "the kernel to notice the unplugging")
            ask(b"usb-send", b"usb error -5")
            start = serial.stat().st_size
            _monitor(process, "device_add " + adapter)
            _module_call(shell, b"usb-open", b"usb open 0403:6001")
            both_ways(b"after replugging")
            ask(b"usb-close", b"usb closed")
            if _memory_used(shell) > used[1] + 64:
                raise RuntimeError("unplugging and replugging leaked memory")
            print("PASS: reset, unplugging and replugging of a module's USB device")
        _monitor(process, "quit")
        process.wait(timeout=5)
    except Exception:
        if serial.exists():
            print(serial.read_text(errors="replace")[-8000:])
        raise
    finally:
        server.close()
        _stop_process(process)
        process.stdin.close()


def _add_many_files(disk, directory):
    """Put more than one old listing buffer of entries on the test disk."""
    subprocess.run(["mmd", "-i", f"{disk}@@1048576", "::/many"], check=True)
    sources = []
    for number in range(300):
        source = directory / f"many-{number:03}.txt"
        source.write_bytes(b"x")
        sources.append(str(source))
    subprocess.run(
        ["mcopy", "-o", "-i", f"{disk}@@1048576", *sources, "::/many/"],
        check=True,
    )


def _check_folders(telnet_port, disk):
    """Create the folder for settings, and use it."""
    with _telnet(telnet_port, 20) as client:
        for command in ("mkdir /MantOS", "mkdir /MantOS/conf", "cp /bin/hello /MantOS/conf/hello"):
            client.sendall(command.encode() + b"\r\n")
            _read_until(client, b"\r\nmsh> ")
        client.sendall(b"/MantOS/conf/hello\r\n")
        _read_until(client, b"Hello from MantOS!\r\nmsh> ")

        def answer(command):
            client.sendall(command.encode() + b"\r\n")
            return _read_until(client, b"\r\nmsh> ") if command.startswith("/") else _read_until(client, b"msh> ")

        long_name = "/MantOS/A-rather-long-name.text"
        if b"could not" in answer(f"mv /MantOS/conf/hello {long_name}"):
            raise RuntimeError("a file could not move to another folder")
        if b"Hello from MantOS!" not in answer(long_name):
            raise RuntimeError("the moved file does not run")
        if b"could not rename" not in answer(f"mv {long_name} /tmp/moved"):
            raise RuntimeError("a file moved from the disk to the memory")
        if b"could not" in answer(f"mv {long_name} /MantOS/conf/hello"):
            raise RuntimeError("the file could not move back")

        listing = answer("ls /many")
        for number in range(300):
            if f"many-{number:03}.txt\r\n".encode() not in listing:
                raise RuntimeError(f"large folder omitted entry {number}")
        detailed = answer("ls -l /many")
        if not re.search(rb"\d{4}-\d{2}-\d{2} \d{2}:\d{2} many-000.txt", detailed):
            raise RuntimeError(f"detailed listing has no formatted time: {detailed!r}")
        for number in range(300):
            if f"many-{number:03}.txt".encode() not in detailed:
                raise RuntimeError(f"detailed folder omitted entry {number}")
        answer("cp /bin/hello /MantOS/conf/timestamp")
        info = subprocess.run(
            ["mdir", "-i", f"{disk}@@1048576", "::/MantOS/conf/timestamp"],
            check=True,
            capture_output=True,
            text=True,
        ).stdout
        # mtools prints H:MM; MantOS listings separately require HH:MM above.
        if not re.search(r"\d{4}-\d{2}-\d{2}\s+\d{1,2}:\d{2}", info):
            raise RuntimeError(f"mdir did not show the written timestamp: {info!r}")


def _check_settings(telnet_port):
    """Change settings from the shell, and check that wrong ones are not saved."""
    with _telnet(telnet_port, 20) as client:
        def answer(command):
            client.sendall(command.encode() + b"\r\n")
            return _read_until(client, b"\r\nmsh> ").split(b"\r\n", 1)[1]

        before = answer("cat /MantOS/conf/network.yml")
        if not before.startswith(b"address: dhcp\r\n") or b"time: 10.0.2.2\r\n" not in before:
            raise RuntimeError(f"network.yml has unexpected start: {before!r}")
        without_time = before.replace(b"time: 10.0.2.2\r\n", b"", 1)
        for command, expected in (
            ("settings set network.time none", b"Saved. This applies after a restart."),
            ("settings get network.time", b"none\r\n"),
            ("settings list network.t", b"network.time = none\r\n"),
            ("cat /MantOS/conf/network.yml", b"time: none"),
            ("settings set network.gateway 1.2.3", b"settings: network.gateway: use an address"),
            ("settings set network.address 192.168.1.5/24", b"does not fit to the others"),
            ("settings get network.address", b"dhcp\r\n"),
            ("settings get password", b"password is secret"),
            ("settings list password", b"password = (secret)\r\n"),
            ("settings reset network.time", b"Saved."),
            ("settings get network.time", b"pool.ntp.org\r\n"),
        ):
            output = answer(command)
            if expected not in output:
                raise RuntimeError(f"{command!r} answered {output!r}")
        after = answer("cat /MantOS/conf/network.yml")
        if after != without_time:
            raise RuntimeError(f"network.yml changed from {without_time!r} to {after!r}")
        output = answer("settings set network.time 10.0.2.2")
        if b"Saved." not in output:
            raise RuntimeError(f"settings set network.time answered {output!r}")
        restored = answer("cat /MantOS/conf/network.yml")
        if restored != before:
            raise RuntimeError(f"network.yml changed from {before!r} to {restored!r}")


def _check_large_program(telnet_port):
    """A program of several MiB with much stack, 100 arguments and an environment."""
    with _telnet(telnet_port, 60) as shell, _telnet(telnet_port, 60) as other:
        shell.sendall(b"/bin/largetest /bin/largetest\r\n")
        shell.setblocking(False)
        output, silence = b"", 0
        while b"msh> " not in output:
            asked = time.monotonic()
            other.sendall(b"pwd\r\n")
            _read_until(other, b"msh> ")
            silence = max(silence, time.monotonic() - asked)
            try:
                output += shell.recv(4096)
            except BlockingIOError:
                pass
        if b"largetest ok" not in output:
            raise RuntimeError(f"the large program failed: {output!r}")
        # Loading takes seconds, and the others must run meanwhile.
        if silence > 1:
            raise RuntimeError(f"nothing else ran for {silence:.1f} s while a program was loaded")
    print(f"PASS: a program of several MiB with 100 arguments and an environment; "
          f"others waited at most {silence:.2f} s")


def _check_kernel_reload(telnet_port, serial, wait):
    """`kernel reload` refuses what is no kernel and starts one that is, twice."""
    with _telnet(telnet_port, 20) as client:
        client.sendall(b"kernel reload /bin/load\r\n")
        reply = _read_until(client, b"msh> ")
        if b"not a supported kernel" not in reply:
            raise RuntimeError(f"kernel reload took a program for a kernel: {reply!r}")
        client.sendall(b"kernel reload /reload.bin " + b"0" * 64 + b"\r\n")
        if b"another SHA-256" not in _read_until(client, b"msh> "):
            raise RuntimeError("kernel reload ignored the digest")
    for number in (1, 2):
        start = serial.stat().st_size
        with _telnet(telnet_port, 20) as client:
            client.sendall(b"kernel reload /reload.bin\r\n")
            _read_until(client, b"The connection ends now.")
            wait(start, RELOAD_SERIAL_MARKER, f"the reloaded kernel {number}")
        wait(start, b"DHCP: lease acquired", f"the network after reload {number}")
        time.sleep(2)
        with _telnet(telnet_port, 20) as client:
            client.sendall(b"ps\r\n")
            _read_until(client, b"msh> ")


def _shell_answers(port, timeout, deadline=None):
    with _telnet(port, timeout, connect_timeout=timeout, deadline=deadline) as client:
        if deadline is not None:
            client.settimeout(_remaining(deadline))
        client.sendall(b"pwd\r\n")
        output = _read_until(client, b"msh> ", deadline=deadline)
    if not re.search(rb"(?:^|\r?\n)/\r?\n", output):
        raise RuntimeError(f"pwd did not answer with the current directory: {output!r}")


def _wait_for_shell(port, deadline):
    last_error = None
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError("the shell did not answer before the deadline") from last_error
        try:
            _shell_answers(port, min(remaining, 1), deadline=deadline)
        except (OSError, RuntimeError) as error:
            last_error = error
        else:
            if time.monotonic() > deadline:
                raise TimeoutError("the shell answered after the deadline")
            return
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError("the shell did not answer before the deadline") from last_error
        time.sleep(min(0.05, remaining))


def _check_restart_timing(telnet_port, serial, wait, timeout):
    measurements = {}
    for name, command, marker in (
        ("kernel reload", b"kernel reload /reload.bin\r\n", RELOAD_SERIAL_MARKER),
        ("restart", b"restart\r\n", RESTART_SERIAL_MARKER),
    ):
        deadline = time.monotonic() + timeout
        with _telnet(telnet_port, 20, connect_timeout=20, deadline=deadline) as client:
            start = serial.stat().st_size
            began = time.monotonic()
            client.sendall(command)
            output = wait(start, marker, f"the serial transition after {name}", deadline)
            if marker not in output:
                raise RuntimeError(f"{name} did not produce its serial transition marker")
            if name == "restart" and RELOAD_SERIAL_MARKER in output:
                raise RuntimeError("restart started the reloaded kernel instead of the installed one")
            _wait_for_shell(telnet_port, deadline)
            measurements[name] = time.monotonic() - began
    for name, elapsed in measurements.items():
        print(f"{name} to a responding shell: {elapsed:.3f} s")
    difference = measurements["kernel reload"] - measurements["restart"]
    print(f"difference (kernel reload - restart): {difference:+.3f} s")
    print("PASS: compared kernel reload and restart to a responding shell")
    return measurements


def _check_watchdog(qemu, run_dir, disk, port, telnet_port, timeout):
    """On a chipset with a watchdog, a reloaded kernel which hangs ends in the installed one."""
    serial = run_dir / "serial-watchdog.log"
    command = _qemu_command(qemu, serial, disk, port, telnet_port) + [
        "-machine", "q35", "-global", "ICH9-LPC.noreboot=false",
    ]
    process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL)

    def wait(start, needle, description):
        # A hang lasts until the watchdog's timer has run out twice.
        deadline = time.monotonic() + timeout + 60
        while True:
            try:
                data = _wait_serial(serial, process, deadline, lambda data: needle in data[start:], description)
                return data[start:]
            except OSError:
                if time.monotonic() >= deadline:
                    raise
                time.sleep(0.05)

    def reload(name, needle, description):
        start = serial.stat().st_size
        with _telnet(telnet_port, 20) as client:
            client.sendall(f"kernel reload {name}\r\n".encode())
            _read_until(client, b"The connection ends now.")
            wait(start, needle, description)
        return start

    try:
        wait(0, b"DHCP: lease acquired", "the network on q35")
        start = reload("/reload.bin", b"boot: reloaded kernel confirmed", "a reloaded kernel to confirm itself")
        wait(start, b"DHCP: lease acquired", "the network after the reload")
        time.sleep(2)
        began = time.monotonic()
        start = reload("/hang.bin", b"boot: memory checkpoint", "the watchdog to end the hanging kernel")
        if time.monotonic() - began < 20:
            raise RuntimeError("the PC reset before the watchdog could have done it")
        output = wait(start, b"DHCP: lease acquired", "the network after the watchdog")
        if b"(started by reload)" in output:
            raise RuntimeError("the watchdog did not end in the installed kernel")
    finally:
        _stop_process(process)
        process.stdin.close()


def _write_startup_list(disk, run_dir):
    """Another implementation of FAT32 must accept the folders made by MantOS."""
    startup = run_dir / "startup.yml"
    startup.write_text("programs:\n  - /bin/hello\n  - /bin/telnetd\n")
    subprocess.run([MCOPY, "-o", "-i", f"{disk}@@1048576",
                    startup, "::/MantOS/conf/startup.yml"], check=True)


def _qemu_command(qemu, serial, disk, port, telnet_port, fileserver_port=None):
    forwarding = f"hostfwd=tcp:127.0.0.1:{port}-:80,hostfwd=tcp:127.0.0.1:{telnet_port}-:23"
    if fileserver_port is not None:
        forwarding += f",hostfwd=tcp:127.0.0.1:{fileserver_port}-:8080"
    return [
        qemu, "-display", "none", "-monitor", "stdio", "-no-shutdown", "-rtc", "base=utc",
        "-serial", f"file:{serial}", "-drive", f"file={disk},format=raw",
        "-netdev", f"user,id=net0,restrict=on,{forwarding}", "-device", "e1000,netdev=net0",
    ]


def _check_wifi_module(qemu, run_dir, disk, port, telnet_port, timeout):
    """Calls 84 to 87 with a module as driver: missing, answering, crashed and hung."""
    copy = run_dir / "wifi.img"
    shutil.copy(disk, copy)
    for name, text in (("modules.yml", "modules:\n  - wifi\n"),
                       ("devices.yml", "wifi: usb 0403:6001\n")):
        (run_dir / name).write_text(text)
        _mcopy(copy, str(run_dir / name), f"::/MantOS/conf/{name}")
    # The test module answers in place of the driver.
    module = Path(__file__).resolve().parents[2] / (
        "programs/testmodule/target/x86_64-unknown-none/release/testmodule")
    for folder in ("current", "fallback"):
        _mcopy(copy, str(module), f"::/MantOS/kernel/{folder}/wifi")
    serial = run_dir / "serial-wifi.log"
    command = _qemu_command(qemu, serial, copy, port, telnet_port) + [
        "-device", "qemu-xhci,id=xhci"]
    process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL)
    try:
        _wait_serial(serial, process, time.monotonic() + timeout,
                     lambda data: b"DHCP: lease acquired" in data, "the network")
        with _telnet(telnet_port, 30) as shell:
            def run_command(command):
                shell.sendall(command + b"\r\n")
                return _read_until(shell, b"msh> ")

            def expect(arguments, expected, seconds=0):
                deadline = time.monotonic() + seconds
                while True:
                    output = run_command(b"/bin/testmodule wifi-probe " + arguments)
                    if expected in output:
                        return
                    if time.monotonic() >= deadline:
                        raise RuntimeError(f"{arguments!r} got {output!r}, not {expected!r}")
                    time.sleep(0.5)

            idle = b"wifi state 0 error 0 count 1 active -1"
            join = b"join %s test-password"
            run_command(b"module stop wifi")
            expect(b"status", b"wifi state 5 error 0 count 0", 10)
            expect(b"scan", b"wifi scan -1")
            expect(join % b"fake", b"wifi join -1")
            run_command(b"module start wifi")
            expect(b"status", idle, 10)
            expect(b"driver", b"wifi driver -2")
            expect(join % b"fake", b"wifi join 0")
            expect(b"status", b"wifi state 3 error 0 count 1 active 0", 10)
            expect(b"join fake wrong-password", b"wifi join 0")
            expect(b"status", b"wifi state 4 error -7", 10)
            expect(b"scan", b"wifi scan 0")
            expect(b"status", idle, 10)
            print("PASS: calls 84 to 87 reach the module, and without it they are refused")
            for name in (b"crash", b"hang"):
                expect(join % name, b"wifi join 0")
                # The manager starts another one, which knows nothing of before.
                expect(b"status", idle, 20)
            print("PASS: a module which crashes or hangs is forgotten and started again")
            expect(join % b"mute", b"wifi join 0")
            expect(b"status", b"wifi state 2")
            start = time.monotonic()
            # A minute of the guest's clock, which may run slowly under load.
            expect(b"status", b"wifi state 4 error -3", 150)
            print(f"the command ran out of time after {time.monotonic() - start:.0f} s")
            expect(b"scan", b"wifi scan 0")
            expect(b"status", idle, 10)
            if b"test-password" in run_command(b"log"):
                raise RuntimeError("a password got into the log")
            print("PASS: a module which does not answer runs out of time")

            def logged(text):
                deadline = time.monotonic() + 15
                while text not in run_command(b"log"):
                    if time.monotonic() >= deadline:
                        raise RuntimeError(f"the log lacks {text!r}")
                    time.sleep(0.5)

            # The driver itself, which finds no firmware and then a wrong one.
            run_command(b"module replace wifi /bin/wifidriver")
            logged(b"firmware.bin is missing")
            expect(b"status", b"wifi state 5", 10)
            expect(b"scan", b"wifi scan -1")
            run_command(b"mkdir /MantOS/firmware")
            run_command(b"mkdir /MantOS/firmware/qca9377")
            for name in (b"firmware.bin", b"board.bin"):
                run_command(b"cp /hello.txt /MantOS/firmware/qca9377/" + name)
            run_command(b"module stop wifi")
            run_command(b"module start wifi")
            run_command(b"module replace wifi /bin/wifidriver")
            logged(b"board.bin is not the file it should be")
            expect(b"status", b"wifi state 5")
            print("PASS: the Wi-Fi driver names a missing or wrong firmware file")
        _monitor(process, "quit")
        process.wait(timeout=5)
    except Exception:
        if serial.exists():
            print(serial.read_text(errors="replace")[-8000:])
        raise
    finally:
        if process.poll() is None:
            process.kill()


def _check_e1000e_ping(disk, kernel, qemu, run_dir):
    root = Path(__file__).resolve().parents[2]
    subprocess.run([
        sys.executable, str(root / "tools/qemu/ping_qemu_test.py"),
        "--disk", str(disk), "--kernel", str(kernel),
        "--program", str(root / "programs/ping/target/x86_64-unknown-none/release/ping"),
        "--mcopy", MCOPY, "--qemu", qemu,
        "--machine", "q35", "--nic", "e1000e",
        "--run-dir", str(run_dir / "ping-e1000e"),
    ], check=True)


def _prepare_modules(disk, run_dir):
    root = Path(__file__).resolve().parents[2]
    subprocess.run(["make", "largetest_program"], cwd=root, check=True, stdout=subprocess.DEVNULL)
    subprocess.run([MCOPY, "-o", "-i", f"{disk}@@1048576",
                    root / "programs/largetest/target/x86_64-unknown-none/release/largetest",
                    "::/bin/largetest"], check=True)
    current = root / "programs/testmodule/target/x86_64-unknown-none/release/testmodule"
    fallback = root / "programs/testmodule/target/fallback/x86_64-unknown-none/release/testmodule"
    for folder in ("::/MantOS/kernel", "::/MantOS/kernel/current", "::/MantOS/kernel/fallback"):
        subprocess.run(["mmd", "-D", "s", "-i", f"{disk}@@1048576", folder],
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    config = run_dir / "modules.yml"
    config.write_text("modules:\n  - test-module\n  - missing-module\n")
    _mcopy(disk, str(config), "::/MantOS/conf/modules.yml")
    _mcopy(disk, str(current), "::/MantOS/kernel/current/test-module")
    _mcopy(disk, str(fallback), "::/MantOS/kernel/fallback/test-module")


def run(disk, kernel, qemu, timeout, run_dir, artifact_dir=None, only=None):
    global PASSWORD, OLD_PASSWORD, NEW_PASSWORD
    PASSWORD = secrets.token_hex(16).encode()
    OLD_PASSWORD = PASSWORD
    NEW_PASSWORD = secrets.token_hex(16).encode()
    port = _free_port()
    telnet_port = _free_port()
    fileserver_port = _free_port()
    while fileserver_port in (port, telnet_port):
        fileserver_port = _free_port()
    while telnet_port in (port, fileserver_port):
        telnet_port = _free_port()
    prompt = PROMPT.encode()
    serial = run_dir / "serial.log"
    copy = _prepare_x86_disk(disk, kernel, run_dir)
    _add_many_files(copy, run_dir)
    for folder in ("::/MantOS", "::/MantOS/conf"):
        subprocess.run(["mmd", "-D", "s", "-i", f"{copy}@@1048576", folder],
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    _mcopy(copy, str(_password_file(run_dir, PASSWORD)), "::/MantOS/conf/password.yml")
    network = run_dir / "network.yml"
    network.write_text(
        "address: dhcp\nfallback: 10.0.2.15/24\n"
        "gateway: 10.0.2.2\ndns: 10.0.2.3\ntime: 10.0.2.2\n"
    )
    _mcopy(copy, str(network), "::/MantOS/conf/network.yml")
    _prepare_modules(copy, run_dir)
    _mcopy(copy, str(kernel), "::/reload.bin")
    # A whole image which only halts with interrupts off.
    hang = run_dir / "hang.bin"
    end_offset = 20
    hang.write_bytes(
        b"\xe9\x0b\0\0\0" + b"\0" * 3 + end_offset.to_bytes(8, "little")
        + b"\xfa\xf4\xeb\xfdMNTOSEND"
    )
    _mcopy(copy, str(hang), "::/hang.bin")
    command = _qemu_command(qemu, serial, copy, port, telnet_port, fileserver_port)
    process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL)

    def wait(start, needle, description, deadline=None):
        def ready(data):
            offset = min(start, len(data))
            return needle in data[offset:]

        if deadline is None:
            deadline = time.monotonic() + timeout
        while True:
            try:
                data = _wait_serial(serial, process, deadline, ready, description)
                return data[min(start, len(data)):]
            except OSError:
                if time.monotonic() >= deadline:
                    raise
                time.sleep(0.05)

    try:
        wait(0, prompt, "the first prompt")
        wait(0, b"DHCP: lease acquired", "the DHCP lease")
        time.sleep(1)
        if only == "usb":
            _monitor(process, "quit")
            process.wait(timeout=5)
            process.stdin.close()
            _check_usb_module(qemu, run_dir, copy, port, telnet_port, timeout)
            return
        if only == "wifi":
            _monitor(process, "quit")
            process.wait(timeout=5)
            process.stdin.close()
            _check_wifi_module(qemu, run_dir, copy, port, telnet_port, timeout)
            return
        if only == "watchdog":
            _monitor(process, "quit")
            process.wait(timeout=5)
            process.stdin.close()
            _check_watchdog(qemu, run_dir, copy, port, telnet_port, timeout)
            print("PASS: the watchdog ends a reloaded kernel which hangs")
            return
        if only == "timing":
            _check_restart_timing(telnet_port, serial, wait, timeout)
            _monitor(process, "quit")
            process.wait(timeout=5)
            process.stdin.close()
            return
        if only == "reload":
            _check_kernel_reload(telnet_port, serial, wait)
            print("PASS: kernel reload starts another kernel without a reset")
            _monitor(process, "quit")
            process.wait(timeout=5)
            process.stdin.close()
            return
        start = serial.stat().st_size
        _type(process, "run /bin/parent\n")
        output = wait(start, b"process exited\n" + prompt, "the prompt after /bin/parent")
        if (
            b"parent wait ok" not in output
            or b"stopped: page fault" not in output
            or b"stack-ok" not in output
        ):
            raise RuntimeError(f"fault isolation failed:\n{output.decode('utf-8', 'replace')}")
        print("PASS: a faulting process ends without stopping its parent or the kernel")

        _check_threads(telnet_port)
        _check_thread_ends(telnet_port)

        _login_fails(telnet_port, b"definitely-wrong")
        print("PASS: a wrong telnet password gets no shell")
        _check_idle_clients(port, telnet_port)
        print("PASS: idle web and telnet clients do not block others")
        _check_ping_interrupt(telnet_port)
        _check_clock(telnet_port)
        _check_file_write(telnet_port)
        _check_pipes(telnet_port)
        _check_large_program(telnet_port)
        _check_modules(telnet_port, port)
        start = serial.stat().st_size
        _type(process, "spawn /bin/fileserver\n")
        wait(start, b"fileserver: listening", "the file server to start")
        _check_file_server(fileserver_port, PASSWORD)
        print("PASS: fileserver requires the system password")
        _check_folders(telnet_port, copy)
        print("PASS: folders can be created and used")
        _check_settings(telnet_port)
        print("PASS: settings are checked, saved and reset in the shell")
        _check_log(telnet_port)
        with _telnet(telnet_port, 20) as client:
            client.sendall(b"passwd\r\n")
            _read_until(client, b"Current password: ")
            client.sendall(PASSWORD + b"\r\n")
            _read_until(client, b"New password: ")
            client.sendall(NEW_PASSWORD + b"\r\n")
            _read_until(client, b"New password again: ")
            client.sendall(NEW_PASSWORD + b"\r\n")
            _read_until(client, b"msh> ")
        PASSWORD = NEW_PASSWORD
        _login_fails(telnet_port, OLD_PASSWORD)
        _check_file_server(fileserver_port, PASSWORD, OLD_PASSWORD)
        _check_log(telnet_port)
        with _telnet(telnet_port, 20):
            pass
        print("PASS: passwd changes the running system password")

        # Kill the server while it listens and, in odd rounds, while a client is
        # connected. A listener that outlives its process swallows a request.
        pid = 1
        server_shell = _telnet(telnet_port, 10)
        for round_number in range(5):
            _check_web_server(port, f"web server PID {pid}")
            time.sleep(1)
            client = socket.create_connection(("127.0.0.1", port), 5) if round_number % 2 else None
            try:
                start = serial.stat().st_size
                _type(process, "run /bin/top\n")
                wait(start, b"top> ", "the top prompt")
                _type(process, f"kill {pid}\n")
                wait(start, f"Killed PID {pid}\n".encode(), "the web server to be killed")
                _type(process, "quit\n")
                wait(start, b"process exited\n" + prompt, "the prompt after /bin/top")
            finally:
                if client:
                    client.close()
            server_shell.sendall(b"spawn /bin/webserver\r\n")
            output = _read_until(server_shell, b"msh> ")
            started = re.search(rb"pid=([0-9]+)", output)
            if not started:
                raise RuntimeError(f"could not restart the web server: {output!r}")
            pid = int(started[1])
        _check_web_server(port, f"web server PID {pid}")
        server_shell.close()
        print("PASS: killed web servers release their port, sockets and processes")

        _check_kernel_reload(telnet_port, serial, wait)
        print("PASS: kernel reload starts another kernel without a reset")

        start = serial.stat().st_size
        client = _telnet(telnet_port, 10)
        client.sendall(b"restart\r\n")
        output = wait(start, prompt, "the prompt after the restart command")
        client.close()
        if b"(started by reload)" in output:
            raise RuntimeError("the restart command did not start the installed kernel")
        if output.count(b"boot: memory checkpoint") != 1:
            raise RuntimeError("the kernel restarted more than once after the restart command")
        print("PASS: the restart command boots the kernel again")
        _monitor(process, "quit")
        process.wait(timeout=5)
        process.stdin.close()
        _check_watchdog(qemu, run_dir, copy, port, telnet_port, timeout)
        print("PASS: the watchdog ends a reloaded kernel which hangs")
        _check_usb_module(qemu, run_dir, copy, port, telnet_port, timeout)
        _check_wifi_module(qemu, run_dir, copy, port, telnet_port, timeout)
        _write_startup_list(copy, run_dir)
        serial = run_dir / "serial-startup-list.log"
        command = _qemu_command(qemu, serial, copy, port, telnet_port)
        process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL)
        output = wait(0, b"telnetd: listening", "telnet from the startup list")
        with _telnet(telnet_port, 10) as client:
            client.sendall(b"ps\r\n")
            programs = _read_until(client, b"\r\nmsh> ")
            client.sendall(b"log\r\n")
            log = _read_until(client, b"msh> ")
        if b"webserver" in output + programs or b"telnetd" not in programs:
            raise RuntimeError(f"the startup list was not used: {programs!r}")
        if b"/MantOS/conf/startup.yml: /bin/hello ended after" not in log:
            raise RuntimeError(f"the early startup exit was not logged: {log!r}")
        print("PASS: only the programs of the startup list start and early exit is logged")
        _monitor(process, "quit")
        process.wait(timeout=5)
        process.stdin.close()
        subprocess.run(["mdel", "-i", f"{copy}@@1048576", "::/MantOS/conf/password.yml"], check=True)
        serial = run_dir / "serial-no-password.log"
        command = _qemu_command(qemu, serial, copy, port, telnet_port)
        process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL)
        wait(0, b"telnetd: no system password; set one with passwd", "missing password report")
        try:
            with socket.create_connection(("127.0.0.1", telnet_port), 2) as client:
                client.settimeout(2)
                data = client.recv(1024)
                if data:
                    raise RuntimeError(f"telnet answered without a password file: {data!r}")
        except OSError:
            pass
        print("PASS: telnet refuses to start without a password file")
        _monitor(process, "quit")
        process.wait(timeout=5)
        for log in run_dir.glob("serial*.log"):
            warning = re.search(r"kernel stack nearly full.*", log.read_text(errors="replace"))
            if warning:
                raise RuntimeError(f"{log.name}: {warning[0]}")
    except Exception:
        print(serial.read_text(errors="replace")[-12000:])
        if artifact_dir is not None:
            artifact_dir.mkdir(parents=True, exist_ok=True)
            try:
                _monitor(process, f"screendump {artifact_dir / 'regression.ppm'}")
                time.sleep(1)
                for log in run_dir.glob("serial*.log"):
                    shutil.copy(log, artifact_dir / log.name)
            except (OSError, ValueError):
                pass
        raise
    finally:
        _stop_process(process)
        process.stdin.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--disk", required=True, type=Path)
    parser.add_argument("--kernel", required=True, type=Path)
    parser.add_argument("--qemu", default="qemu-system-x86_64")
    parser.add_argument("--timeout", type=float, default=60, help="seconds per step")
    parser.add_argument("--artifacts", type=Path)
    parser.add_argument(
        "--only", choices=["reload", "timing", "watchdog", "usb", "wifi"],
        help="run one check after the start",
    )
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="mantos-regression-") as directory:
        failed = False
        try:
            run(args.disk, args.kernel, args.qemu, args.timeout, Path(directory), args.artifacts, args.only)
        except (OSError, RuntimeError, TimeoutError, ValueError, subprocess.SubprocessError) as error:
            print(f"FAIL: regression: {error}", file=sys.stderr)
            failed = True
        if args.only is None:
            try:
                _check_e1000e_ping(args.disk, args.kernel, args.qemu, Path(directory))
            except (OSError, subprocess.SubprocessError) as error:
                print(f"FAIL: e1000e ping: {error}", file=sys.stderr)
                failed = True
        return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
