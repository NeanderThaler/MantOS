#!/usr/bin/env python3
"""Use MantOS on the board over the network during a run, and report what works.

Start it together with board_run.ps1. It waits until MantOS answers. The run takes one
minute, so everything here must be done in about 45 seconds.
"""

import argparse
import calendar
import os
from pathlib import Path
import re
import socket
import subprocess
import tempfile
import time
import urllib.request

ROOT = Path(__file__).resolve().parents[3]
PAGE = (ROOT / "www/index.html").read_bytes()
PASSWORD = (ROOT / "target/board/password.txt").read_text()
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--host", default="192.168.178.36")
parser.add_argument("--programs", type=int, default=200)
parser.add_argument("--stay", type=int, default=0,
                    help="seconds before the restart, so that the owner can try things; less than the image runs")
parser.add_argument("--std-dir", type=Path, help="run only ARMv6 Rust std checks from this directory")
options = parser.parse_args()
std_programs = ("stdhello", "stdtest", "stdhello-panic", "pico_args_example")
if options.std_dir:
    for program in std_programs:
        if not (options.std_dir / program).is_file():
            parser.error(f"missing ARMv6 program: {program}")
HOST = options.host
failed = []


def say(*words):
    print(time.strftime("%H:%M:%S"), *words, flush=True)


class Shell:
    """A telnet session with msh."""

    def __init__(self):
        self.socket = socket.create_connection((HOST, 23), 10)
        self.socket.settimeout(40)
        self.data = b""
        self.until(b"Password: ")
        self.socket.sendall(PASSWORD.encode() + b"\r\n")
        self.until(b"msh> ")
        # The size of the window, 100 columns and 30 rows.
        self.socket.sendall(b"\xff\xfb\x1f\xff\xfa\x1f\0\x64\0\x1e\xff\xf0")

    def until(self, text):
        while text not in self.data:
            got = self.socket.recv(4096)
            assert got, f"closed after {self.data!r}"
            self.data += got
        end = self.data.index(text) + len(text)
        taken, self.data = self.data[:end], self.data[end:]
        return re.sub(rb"\xff[\xfb-\xfe].", b"", taken, flags=re.S)

    def run(self, command):
        self.socket.sendall(command.encode() + b"\r\n")
        output = self.until(b"msh> ")[len(command) + 2:-5]
        return output.decode("utf-8", "replace").replace("\r", "")


def check(name, action):
    started = time.perf_counter()
    try:
        say(f"ok    {name}: {action()}  [{time.perf_counter() - started:.2f} s]")
    except Exception as error:
        failed.append(name)
        say(f"FAIL  {name}: {type(error).__name__} {error}")


def page():
    return urllib.request.urlopen(f"http://{HOST}/", timeout=3).read() == PAGE


deadline = time.time() + 300
while True:
    # Linux does not serve this page, so the answer comes from MantOS.
    try:
        if page():
            break
    except OSError:
        pass
    assert time.time() < deadline, "MantOS did not appear"
    time.sleep(0.5)
say(f"MantOS answers at {HOST}")
appeared = time.time()
shell = Shell()
password = PASSWORD
work = Path(tempfile.mkdtemp())
files = f"http://{HOST}:8080"


def shows(command, wanted):
    def action():
        output = shell.run(command)
        assert wanted in output, repr(output)
        return " | ".join(output.strip().splitlines()[-5:])
    return action


def modules():
    """The fallback answers after a crash, and a new version replaces it."""
    def version():
        return shell.run("messages module-call version").strip()

    before = version()
    shell.run("messages module-call crash")
    fallback = version()
    shell.run("module replace test-module /bin/testmodule")
    time.sleep(1)
    after = version()
    assert (before, fallback, after) == ("current", "fallback", "current"), (before, fallback, after)
    return " | ".join(shell.run("module").strip().splitlines())


def curl(*arguments):
    result = subprocess.run(
        ["curl", "-sS", "-m", "20", "-u", f"mantos:{password}", "-w",
         "\n%{http_code} %{speed_upload} %{speed_download}", *arguments],
        capture_output=True, text=True)
    assert result.returncode == 0, result.stderr
    code, up, down = result.stdout.split()[-3:]
    return int(code), float(up) / 1000, float(down) / 1000


def file_server():
    code, _, _ = curl("-o", os.devnull, f"{files}/bin/hello")
    assert code == 200, code
    return "authenticated GET succeeded"


def send_program():
    path = work / "hello"
    assert curl("-o", str(path), f"{files}/bin/hello")[0] == 200
    assert curl("-T", str(path), "-o", os.devnull, f"{files}/tmp/uploaded")[0] == 201
    output = shell.run("/tmp/uploaded")
    assert output == "Hello from MantOS!\n", output
    return f"{path.stat().st_size} bytes sent and started"


def there_and_back():
    data = os.urandom(1 << 20)
    sent, received = work / "sent", work / "received"
    sent.write_bytes(data)
    ups, downs = [], []
    for _ in range(3):
        code, up, _ = curl("-T", str(sent), "-o", os.devnull, f"{files}/tmp/large")
        assert code == 201, code
        code, _, down = curl("-o", str(received), f"{files}/tmp/large")
        assert code == 200, code
        assert received.read_bytes() == data, "the content is different"
        shell.run("rm /tmp/large")
        ups.append(f"{up:.0f}")
        downs.append(f"{down:.0f}")
    shell.run("rm /tmp/uploaded")
    return f"up {', '.join(ups)} KB/s, down {', '.join(downs)} KB/s, same content"


def small_pages():
    steps = [], [], []
    for _ in range(40):
        times = [time.perf_counter()]
        with socket.create_connection((HOST, 80), 5) as client:
            times.append(time.perf_counter())
            client.sendall(b"GET / HTTP/1.1\r\n\r\n")
            data = client.recv(65536)
            times.append(time.perf_counter())
            while part := client.recv(65536):
                data += part
        times.append(time.perf_counter())
        assert data.endswith(PAGE), data
        for step, start, end in zip(steps, times, times[1:]):
            step.append((end - start) * 1000)
    texts = [f"{name} {sorted(step)[20]:.1f} ({min(step):.1f} to {max(step):.1f})"
             for name, step in zip(("connect", "first byte", "end"), steps)]
    network = "module" if "netstack" in shell.run("module") else "kernel"
    return f"{', '.join(texts)} ms; network in the {network}"


def large_program():
    """Sends a program of several MiB, copies it, renames the copy and starts it."""
    code, up, _ = curl("-T", str(ROOT / "target/board/largetest"), "-o", os.devnull, f"{files}/tmp/big")
    assert code == 201, code
    name = "/tmp/A-rather-long-name.program"
    for command in "cp /tmp/big /tmp/copy", f"mv /tmp/copy {name}":
        output = shell.run(command)
        assert output == "", (command, output)
    started = time.perf_counter()
    output = shell.run(f"{name} {name}")
    assert output == "largetest ok\n", output
    seconds = time.perf_counter() - started
    shell.run(f"rm /tmp/big {name}")
    return f"sent with {up:.0f} KB/s, copied, renamed, and run twice in {seconds:.1f} s"


def date():
    text = shell.run("date").strip()
    numbers = [int(number) for number in re.findall(r"\d+", text)[:6]]
    assert len(numbers) == 6, text
    behind = time.time() - calendar.timegm(numbers)
    assert abs(behind) < 5, f"{text} is {behind:.0f} s behind this PC"
    return f"{text}, {abs(behind):.0f} s from this PC"


def save_records():
    """Keeps what MantOS tells about itself, because it is lost after the run."""
    lines = 0
    for name, command in (("log.txt", "log"), ("usb.txt", "cat /tmp/usb.txt")):
        text = shell.run(command)
        (ROOT / "target/board" / name).write_text(text, encoding="utf-8")
        lines += text.count("\n")
    return f"{lines} lines in target/board/log.txt and usb.txt"


def restart():
    shell.socket.sendall(b"restart\r\n")
    started = time.time()
    # The Pi stops when its watchdog ends, up to 12 seconds later.
    while time.time() < started + 16:
        try:
            page()
        except OSError:
            return f"MantOS ended after {time.time() - started:.0f} s"
        time.sleep(0.2)
    raise AssertionError("MantOS still answers")


def many_programs():
    for _ in range(options.programs):
        assert "pid=" in shell.run("spawn load 1 600")
    count = shell.run("ps").count(" load\n")
    assert count >= options.programs, count
    return f"{count} at once"


def std_checks():
    import sys
    sys.path.insert(0, str(ROOT / "tools"))
    from std.check import require_panic_exit

    for name in std_programs:
        code, _, _ = curl("-T", str(options.std_dir / name), "-o", os.devnull, f"{files}/tmp/{name}")
        if code != 201:
            raise RuntimeError(f"upload {name}: HTTP {code}")
    check("std arguments", shows("/tmp/stdhello alpha beta alpha", 'Hello from std: {"alpha": 2, "beta": 1}'))
    for test, expected in (
        ("thread-test", "threads ok"),
        ("stack-growth-test", "stack growth ok"),
        ("thread-stress-test", "thread stress ok"),
        ("sync-test", "sync ok"),
        ("thread-exit-test", "thread exit ok"),
        ("catch-unwind-test", "catch unwind ok"),
        ("thread-panic-join-test", "thread panic join ok"),
        ("uncaught-thread-panic-test", "uncaught thread panic survived"),
        ("timeout-test", "timeouts ok"),
    ):
        check(test, shows(f"/tmp/stdtest {test}", expected))
    check("pico-args", shows("/tmp/pico_args_example --name MantOS", "pico-args MantOS"))
    for name, diagnostic, status in (("stdhello-panic", "stdhello panic", 101),
                                     ("pico_args_example", "panicked at", 1)):
        output = shell.run(f"/tmp/{name}")
        require_panic_exit(output, diagnostic, status)
        say(f"ok    {name} panic exit {status}")
    return "ARMv6 binaries in RAM"


check("records", save_records)
if options.std_dir:
    check("std", std_checks)
    check("records at the end", save_records)
    check("restart", restart)
    say("ALL CORRECT" if not failed else f"FAILED: {failed}")
    raise SystemExit(bool(failed))
check("date from the internet", date)
check("a program", shows("hello", "Hello from MantOS!"))
check("messages between programs", shows("messages test", "messages-test ok"))
check("speed of messages", shows("messages speed", " us"))
check("name lookup", shows("nslookup example.com", "Address: "))
check("ping to the internet", shows("ping -c 2 example.com", " received"))
check("alloc", shows("worker heap 7 500", "heap ok"))
check("compress with a foreign crate", shows("worker pack 102400", "pack ok 102400"))
check("a crash is named", shows("worker fault", "Program stopped by a fault"))
check("pipe into a file", shows("ls /bin | grep hell > /tmp/found", ""))
check("file as input", shows("cat < /tmp/found | cat", "hello"))
check("size and time of a file", shows("ls -l /tmp", time.strftime("%Y-%m-%d ", time.gmtime())))
check("settings", shows("ls /MantOS/conf", "startup.yml"))
check("a page from the internet", shows("fetch http://example.com/", "Example Domain"))
check("file server", file_server)
time.sleep(0.5)
check("send a program and start it", send_program)
check("1 MB there and back", there_and_back)
check("40 small web pages", small_pages)
check("a program of 3 MiB", large_program)
check("many programs", many_programs)
check("web page", page)
time.sleep(max(0, appeared + min(options.stay, 280) - time.time()))
if "test-module" in shell.run("module"):
    check("crash and replacement of a module", modules)
check("records at the end", save_records)
check("restart", restart)
say("ALL CORRECT" if not failed else f"FAILED: {failed}")
raise SystemExit(bool(failed))
