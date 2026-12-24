#!/usr/bin/env python3
"""Check in QEMU that MantOS survives faulting and killed programs, idle
network clients, and a warm reset.

Usage: python3 tools/qemu_regression.py --disk mantoshdd.img --kernel kernel/x64/kernel64.bin

The disk needs current programs. It is copied first
and never modified.
"""

import argparse
import base64
import hashlib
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
from conformance import PROMPT, _prepare_x86_disk, _stop_process, _wait_serial

# The default keyboard layout is German, where Shift+7 types a slash.
KEYS = {"/": "shift-7", " ": "spc", "\n": "ret"}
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


def _telnet(port, timeout, password=None):
    client = socket.create_connection(("127.0.0.1", port), 5)
    client.settimeout(timeout)
    _read_until(client, b"Password: ")
    client.sendall((PASSWORD if password is None else password) + b"\r\n")
    _read_until(client, b"msh> ")
    return client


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
    salt = os.urandom(16)
    digest = hashlib.pbkdf2_hmac("sha256", password, salt, 20000)
    path = directory / "password.yml"
    path.write_bytes((
        "algorithm: pbkdf2-sha256\niterations: 20000\n"
        f"salt: {salt.hex()}\nhash: {digest.hex()}\n"
    ).encode())
    return path


def _read_until(client, needle):
    data = b""
    while needle not in data:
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
        match = re.search(rb"clock-us=(\d+) ticks=(\d+)", output)
        if not match:
            raise RuntimeError(f"clock comparison did not print both clocks: {output!r}")
        clock_seconds = int(match.group(1)) / 1_000_000
        tick_seconds = int(match.group(2)) / 100
        if abs(clock_seconds - host_elapsed) > 2 or abs(clock_seconds - tick_seconds) > 2:
            raise RuntimeError(
                f"clock mismatch: guest={clock_seconds:.3f}s host={host_elapsed:.3f}s "
                f"ticks={tick_seconds:.3f}s"
            )
        print(
            f"PASS: 30 s clock={clock_seconds:.3f}s host={host_elapsed:.3f}s "
            f"ticks={tick_seconds:.3f}s"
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
        if b"Executable exited with an error" not in output:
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
        if before != after:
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


def _check_netstack_recovery(telnet_port, web_port):
    """A crashed network module resets old TCP connections and restores listeners."""
    shell = _telnet(telnet_port, 20)
    shell.sendall(b"module\r\n")
    output = _read_until(shell, b"msh> ")
    match = re.search(rb"netstack running (?:current|fallback) pid=(\d+)", output)
    if not match:
        shell.close()
        raise RuntimeError(f"netstack is not running: {output!r}")
    pid = int(match.group(1))
    old_web = socket.create_connection(("127.0.0.1", web_port), 5)
    old_web.settimeout(10)
    old_web.sendall(b"GET / HTTP/1.1\r\n\r\n")
    response = _read_until(old_web, b"\r\n\r\n")
    if not response.startswith(b"HTTP/1.1 200 OK"):
        raise RuntimeError(f"web page did not load before netstack was killed: {response!r}")
    head, _, body = response.partition(b"\r\n\r\n")
    length = int(re.search(rb"Content-Length: (\d+)", head)[1])
    while len(body) < length:
        part = old_web.recv(4096)
        if not part:
            break
        body += part
    if len(body) != length:
        raise RuntimeError(f"web page was incomplete: {len(body)} of {length} bytes")
    old_web_pending = socket.create_connection(("127.0.0.1", web_port), 5)
    old_web_pending.settimeout(10)
    old_web_pending.sendall(b"GET / HTTP/1.1\r\n")
    old_telnet = _telnet(telnet_port, 10)
    try:
        shell.sendall(f"kill {pid}\r\n".encode())
        shell.settimeout(2)
        try:
            _read_until(shell, b"msh> ")
        except (OSError, RuntimeError):
            pass
        shell.close()
        deadline = time.monotonic() + 20
        while True:
            try:
                with socket.create_connection(("127.0.0.1", web_port), 2) as client:
                    client.settimeout(2)
                    client.sendall(b"GET / HTTP/1.1\r\n\r\n")
                    if client.recv(15) == b"HTTP/1.1 200 OK":
                        break
            except OSError:
                pass
            if time.monotonic() >= deadline:
                raise RuntimeError("web listener did not recover after netstack was killed")
            time.sleep(0.2)
        with _telnet(telnet_port, 10) as shell:
            shell.sendall(b"module\r\n")
            status = _read_until(shell, b"msh> ")
        if not re.search(rb"netstack running (?:current|fallback) pid=\d+", status):
            raise RuntimeError(f"netstack is not running after recovery: {status!r}")
        for name, client in (("pending web", old_web_pending), ("telnet", old_telnet)):
            client.settimeout(10)
            try:
                data = client.recv(4096)
                if data:
                    raise RuntimeError(f"old {name} connection still returns data: {data!r}")
            except (ConnectionError, OSError) as error:
                if isinstance(error, socket.timeout):
                    raise RuntimeError(f"old {name} connection hung after netstack died") from error
        old_web.settimeout(10)
        try:
            while old_web.recv(4096):
                pass
        except (ConnectionError, OSError) as error:
            if isinstance(error, socket.timeout):
                raise RuntimeError("loaded web connection hung after netstack died") from error
        _check_web_server(web_port, "after netstack recovery")
    finally:
        old_web.close()
        old_web_pending.close()
        old_telnet.close()
    print("PASS: netstack crash resets old connections and restores web and telnet listeners")


def _check_folders(telnet_port):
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


def _prepare_modules(disk, run_dir, netstack=False):
    root = Path(__file__).resolve().parents[1]
    subprocess.run(["make", "largetest_program"], cwd=root, check=True, stdout=subprocess.DEVNULL)
    subprocess.run([MCOPY, "-o", "-i", f"{disk}@@1048576",
                    root / "programs/largetest/target/x86_64-unknown-none/release/largetest",
                    "::/bin/largetest"], check=True)
    current = root / "programs/testmodule/target/x86_64-unknown-none/release/testmodule"
    fallback = root / "programs/testmodule/target/fallback/x86_64-unknown-none/release/testmodule"
    netstack_current = root / "programs/netstack/target/x86_64-unknown-none/release/netstack"
    netstack_fallback = root / "programs/netstack/target/fallback/x86_64-unknown-none/release/netstack"
    for folder in ("::/MantOS/kernel", "::/MantOS/kernel/current", "::/MantOS/kernel/fallback"):
        subprocess.run(["mmd", "-D", "s", "-i", f"{disk}@@1048576", folder],
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    config = run_dir / "modules.yml"
    config.write_text("modules:\n  - test-module\n  - missing-module\n" + ("  - netstack\n" if netstack else ""))
    _mcopy(disk, str(config), "::/MantOS/conf/modules.yml")
    _mcopy(disk, str(current), "::/MantOS/kernel/current/test-module")
    _mcopy(disk, str(fallback), "::/MantOS/kernel/fallback/test-module")
    if netstack:
        _mcopy(disk, str(netstack_current), "::/MantOS/kernel/current/netstack")
        _mcopy(disk, str(netstack_fallback), "::/MantOS/kernel/fallback/netstack")


def run(disk, kernel, qemu, timeout, run_dir, artifact_dir=None, netstack=False):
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
    _prepare_modules(copy, run_dir, netstack)
    command = _qemu_command(qemu, serial, copy, port, telnet_port, fileserver_port)
    process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL)

    def wait(start, needle, description):
        def ready(data):
            offset = min(start, len(data))
            return needle in data[offset:]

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
        if netstack:
            _check_netstack_recovery(telnet_port, port)
        start = serial.stat().st_size
        _type(process, "spawn /bin/fileserver\n")
        wait(start, b"fileserver: listening", "the file server to start")
        _check_file_server(fileserver_port, PASSWORD)
        print("PASS: fileserver requires the system password")
        _check_folders(telnet_port)
        print("PASS: folders can be created and used")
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

        start = serial.stat().st_size
        client = _telnet(telnet_port, 10)
        client.sendall(b"restart\r\n")
        output = wait(start, prompt, "the prompt after the restart command")
        client.close()
        if output.count(b"boot: memory checkpoint") != 1:
            raise RuntimeError("the kernel restarted more than once after the restart command")
        print("PASS: the restart command boots the kernel again")
        _monitor(process, "quit")
        process.wait(timeout=5)
        process.stdin.close()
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
    parser.set_defaults(netstack=False)
    parser.add_argument("--kernel-network", dest="netstack", action="store_false",
                        help="use the kernel TCP/IP stack instead of netstack")
    parser.add_argument("--module-network", dest="netstack", action="store_true",
                        help="use the user-mode netstack module instead of the kernel stack")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="mantos-regression-") as directory:
        try:
            run(args.disk, args.kernel, args.qemu, args.timeout, Path(directory), args.artifacts,
                args.netstack)
        except (OSError, RuntimeError, TimeoutError, ValueError, subprocess.TimeoutExpired) as error:
            print(f"FAIL: {error}", file=sys.stderr)
            return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
