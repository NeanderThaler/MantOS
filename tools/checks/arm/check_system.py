#!/usr/bin/env python3
"""Run MantOS for the Pi on QEMU's BCM2835 (raspi1ap) and read its display.

A second image has its network on a serial port, where this check answers as a
neighbor, opens the web page and uses the shell.

The system reads its programs from an SD card. Each machine gets a card with the
programs which the builds made; the card is only read.

The kernel keeps a copy of what it sent to the ST7789, and this check reads the
text in it with the same font. QEMU has no such display, so the connection itself
is checked by check_display.py and on the board. Passing is not hardware evidence.
"""

import argparse
import hashlib
import importlib.util
import itertools
import os
from pathlib import Path
import secrets
import re
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import zlib

from check_native_log import (PASSED, RETURN, ROOT, TIMER, WATCHDOG_SECONDS, Machine,
                              device_tree)
from check_probe import read_symbols
from check_selftest import patched

SIZE = 240
FONT = (ROOT / "kernel/shared/assets/spleen-8x16.dat").read_bytes()
SCREEN_STAGE, STATUS_STAGE = 2, 3
ROWS = {"title": 3, "cpu": 27, "memory": 45, "network": 63, "header": 110}
LIST_Y = 127
PI, NEIGHBOR = bytes((192, 168, 178, 36)), bytes((192, 168, 178, 27))
PI_MAC, NEIGHBOR_MAC = bytes((2, 0, 0, 0, 0, 1)), bytes((2, 0, 0, 0, 0, 2))
FIN, SYN, PUSH, ACK = 1, 2, 8, 16
# The virtual clock where nothing outside follows real time: 64 ns an instruction,
# still far slower than the board. With 256 ns, reading and hashing the programs
# of the card took longer than the 30 s which the kernel gives the card.
ICOUNT = "shift=6,sleep=off"
STARTUP = "/bin/status", "/bin/webserver", "/bin/telnetd", "/bin/fileserver", "/bin/hello"
SHELL = "--startup", "/bin/console", *STARTUP[1:]
PASSWORD = b""


def build(*options):
    environment = os.environ.copy()
    environment["MANTOS_PASSWORD"] = PASSWORD.decode()
    if "--serial-network" in options:
        environment["MANTOS_TIME"] = (
            ".".join(map(str, NEIGHBOR)) if "/bin/status" in options else "none"
        )
    else:
        environment.pop("MANTOS_TIME", None)
    output = subprocess.run([sys.executable, ROOT / "tools/build/arm_build.py", "--system", *options],
                            check=True, stdout=subprocess.PIPE, text=True, env=environment).stdout
    print(output.splitlines()[-1])
    return Path(re.search(r"^Trial image: (.*?) \(", output, re.M)[1])


def build_large_program(name):
    spec = importlib.util.spec_from_file_location("pi_build", ROOT / "tools/build/arm_build.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    directory = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target/arm")).resolve()
    return module.build_large_program(directory, name)


def read_line(pixels, y, margin=8):
    """The text of one line. Each character has one color on a plain background."""
    text = ""
    for left in range(margin, SIZE - margin, 8):
        cell = [pixels[(y + row) * SIZE + left:(y + row) * SIZE + left + 8] for row in range(16)]
        background = cell[0][0]
        rows = bytes(sum(0x80 >> x for x in range(8) if row[x] != background) for row in cell)
        index = next((at for at in range(0, 95 * 16, 16) if FONT[at:at + 16] == rows), None)
        text += "?" if index is None else chr(0x20 + index // 16)
    return text


def read_picture(pixels):
    lines = {name: read_line(pixels, y) for name, y in ROWS.items()}
    programs = [read_line(pixels, y) for y in range(LIST_Y, SIZE - 16, 16)]
    return lines, [line for line in programs if line.strip()]


def hdmi_lines(path):
    """Read the 120-column HDMI text from a QMP PPM screendump."""
    data = path.read_bytes()
    header = re.match(rb"P6\s+(\d+)\s+(\d+)\s+255\s", data)
    assert header, "not a binary PPM"
    width, height = map(int, header.groups())
    pixels = data[header.end():]
    assert len(pixels) == width * height * 3

    def pixel(x, y):
        at = (y * width + x) * 3
        return pixels[at:at + 3]

    lines = []
    for y in range(0, min(37 * 16, height - 15), 16):
        line = ""
        for left in range(0, min(120 * 8, width - 7), 8):
            cell = [[pixel(left + x, y + row) for x in range(8)] for row in range(16)]
            background = cell[0][0]
            rows = bytes(sum(0x80 >> x for x in range(8) if row[x] != background) for row in cell)
            index = next((at for at in range(0, 95 * 16, 16) if FONT[at:at + 16] == rows), None)
            line += "?" if index is None else chr(0x20 + index // 16)
        lines.append(line.rstrip())
    return lines


def check_hdmi(qemu, image, tree, directory):
    """Find the fixed header and the web server in the emulated monitor."""
    machine = System(qemu, image, tree, directory)
    path = directory / "hdmi.ppm"
    try:
        deadline = time.monotonic() + 90
        while True:
            assert time.monotonic() < deadline, "HDMI text did not appear"
            assert not machine.word(machine.result), "system stopped before HDMI text"
            machine.call("stop")
            machine.call("screendump", filename=str(path))
            machine.call("cont")
            lines = hdmi_lines(path)
            if any(line.startswith("MantOS ") for line in lines) and any(
                    "webserver: listening" in line for line in lines):
                print("      HDMI:", [line for line in lines if line][-4:])
                return
            time.sleep(0.05)
    finally:
        machine.process.kill()


def save_png(path, pixels):
    rows = b""
    for y in range(SIZE):
        rows += b"\0"
        for value in pixels[y * SIZE:(y + 1) * SIZE]:
            red, green, blue = value >> 11, value >> 5 & 63, value & 31
            rows += bytes((red * 255 // 31, green * 255 // 63, blue * 255 // 31))

    def chunk(kind, data):
        return (struct.pack(">I", len(data)) + kind + data
                + struct.pack(">I", zlib.crc32(kind + data)))

    path.write_bytes(b"\x89PNG\r\n\x1a\n"
                     + chunk(b"IHDR", struct.pack(">2I5B", SIZE, SIZE, 8, 2, 0, 0, 0))
                     + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


def checksum(data):
    data += bytes(len(data) % 2)
    total = sum(struct.unpack(f">{len(data) // 2}H", data))
    while total > 0xFFFF:
        total = (total & 0xFFFF) + (total >> 16)
    return total ^ 0xFFFF


class Neighbor:
    """Another computer on the network of the Pi. Counts what it got."""

    udp_handler = None
    ipv6_handler = None

    def __init__(self, directory):
        self.path = directory / "network"
        self.server = socket.socket(socket.AF_UNIX)
        self.server.bind(str(self.path))
        self.server.listen()
        self.ports = itertools.count(50000)
        self.pings = self.pages = self.sessions = self.sntp_answers = 0
        self.received = b""
        self.error = None
        self.stopping = False
        self.thread = threading.Thread(target=self.run, daemon=True)

    def run(self):
        try:
            self.link, _ = self.server.accept()
            self.link.settimeout(30)
            while not self.stopping:
                if self.sntp_answers == 0:
                    self.sntp()
                self.resolve()
                self.ping()
                assert self.request("/") == (200, (ROOT / "www/index.html").read_bytes())
                assert self.request("/missing")[0] == 404
                self.pages += 1
                if self.pages % 5 == 1:
                    self.shell()
                time.sleep(0.2)
        except Exception as error:
            if not self.stopping:
                self.error = f"{type(error).__name__}: {error}"

    def send(self, kind, payload, target=PI_MAC):
        frame = target + NEIGHBOR_MAC + struct.pack(">H", kind) + payload
        self.link.sendall(struct.pack(">H", len(frame)) + frame)

    def send_ip(self, protocol, payload):
        header = struct.pack(">BBHHHBBH", 0x45, 0, 20 + len(payload), 1, 0, 64, protocol, 0)
        header += NEIGHBOR + PI
        self.send(0x800, header[:10] + struct.pack(">H", checksum(header)) + header[12:] + payload)

    def read(self, start, count):
        while len(self.received) < start + count:
            data = self.link.recv(4096)
            assert data, "the serial port was closed"
            self.received += data
        return self.received[start:start + count]

    def receive(self, kind):
        """The next frame for this computer. Answers questions for its address."""
        while True:
            length, = struct.unpack(">H", self.read(0, 2))
            frame = self.read(2, length)
            self.received = self.received[2 + length:]
            assert frame[6:12] == PI_MAC and length >= 14, frame.hex()
            if frame[12:14] == b"\x08\x06" and frame[20:22] == b"\0\1":
                if frame[38:42] == NEIGHBOR:
                    self.send(0x806, frame[14:20] + b"\0\2" + NEIGHBOR_MAC + NEIGHBOR + PI_MAC + PI)
            elif frame[12:14] == b"\x86\xdd" and self.ipv6_handler is not None:
                self.ipv6_handler(frame)
            elif frame[:6] == NEIGHBOR_MAC and frame[12:14] == struct.pack(">H", kind):
                return frame[14:]

    def receive_ip(self, protocol):
        while True:
            packet = self.receive(0x800)
            size, = struct.unpack(">H", packet[2:4])
            assert packet[12:20] == PI + NEIGHBOR and checksum(packet[:20]) == 0, packet.hex()
            if packet[9] == protocol:
                return packet[20:size]
            if packet[9] == 17 and self.udp_handler is not None:
                self.udp_handler(packet[20:size])

    def resolve(self):
        ask = bytes((0, 1, 8, 0, 6, 4, 0, 1)) + NEIGHBOR_MAC + NEIGHBOR + bytes(6) + PI
        self.send(0x806, ask, target=b"\xff" * 6)
        answer = self.receive(0x806)
        assert answer[6:18] == b"\0\2" + PI_MAC + PI, answer.hex()

    def sntp(self):
        self.resolve()
        segment = self.receive_ip(17)
        source, target, length, _ = struct.unpack(">HHHH", segment[:8])
        assert (source, target, length) == (123, 123, 56), segment.hex()
        request = segment[8:]
        assert len(request) == 48 and request[0] & 7 == 3
        answer = bytearray(48)
        answer[0], answer[1] = 0x24, 2
        answer[24:32] = request[40:48]
        ntp = int(time.time()) + 2_208_988_800
        answer[40:44] = struct.pack(">I", ntp)
        reply = struct.pack(">HHHH", 123, source, 56, 0) + answer
        self.send_ip(17, reply)
        self.sntp_answers += 1

    def ping(self):
        body = struct.pack(">HH", 7, self.pings & 0xFFFF) + bytes(range(56))
        request = b"\x08\0" + struct.pack(">H", checksum(b"\x08\0\0\0" + body)) + body
        self.send_ip(1, request)
        answer = self.receive_ip(1)
        assert answer[:2] == b"\0\0" and answer[4:] == body and checksum(answer) == 0
        self.pings += 1

    def request(self, path):
        """A web request over a TCP connection of its own."""
        connection = Connection(self, 80)
        connection.send(f"GET {path} HTTP/1.1\r\nHost: mantos\r\n\r\n".encode())
        while not connection.ended:
            connection.receive()
        connection.close()
        head, _, body = connection.data.partition(b"\r\n\r\n")
        length = int(re.search(rb"Content-Length: (\d+)", head)[1])
        assert length == len(body), f"{path}: {len(body)} of {length} bytes"
        return int(head.split()[1]), body

    def module_recovery(self, telnet, replacement="/bin/testmodule"):
        """Exercise fallback while the neighbor continues HTTP requests."""
        def call(request, expected):
            for _ in range(30):
                telnet.send(b"messages module-call " + request + b"\r\n")
                output = telnet.wait_for(b"msh> ")
                if expected in output:
                    return output
                time.sleep(0.2)
            telnet.send(b"log\r\n")
            log = telnet.wait_for(b"msh> ")
            raise AssertionError((request, expected, output, log))

        def listing():
            telnet.send(b"module\r\n")
            return telnet.wait_for(b"msh> ")

        def wait_listing(fragment):
            for _ in range(30):
                output = listing()
                if fragment in output:
                    return output
                time.sleep(0.2)
            raise AssertionError((fragment, output))

        call(b"version", b"current")
        output = wait_listing(b"missing-module off")
        print("PI MODULE initial:\n" + output.decode("utf-8", "replace"))
        telnet.send(b"messages module-call crash\r\n")
        telnet.wait_for(b"msh> ")
        call(b"version", b"fallback")
        telnet.send(f"module replace test-module {replacement}\r\n".encode())
        telnet.wait_for(b"msh> ")
        time.sleep(1)
        call(b"version", b"current")
        telnet.send(b"messages module-call hang\r\n")
        telnet.wait_for(b"msh> ")
        call(b"version", b"fallback")
        telnet.send(b"messages module-call crash\r\n")
        telnet.wait_for(b"msh> ")
        output = wait_listing(b"test-module off")
        assert b"failures=3" in output, output
        print("PI MODULE off after three failures:\n" + output.decode("utf-8", "replace"))
        telnet.send(b"module start test-module\r\n")
        telnet.wait_for(b"msh> ")
        call(b"version", b"current")
        output = wait_listing(b"test-module running current")
        print("PI MODULE after start:\n" + output.decode("utf-8", "replace"))
        telnet.send(b"module stop test-module\r\n")
        telnet.wait_for(b"msh> ")
        output = wait_listing(b"test-module off")
        print("PI MODULE after stop:\n" + output.decode("utf-8", "replace"))
        telnet.send(b"log\r\n")
        log = telnet.wait_for(b"msh> ")
        assert b"module test-module" in log and b"missing-module" in log, log
        print(log.decode("utf-8", "replace"))

    def shell(self):
        """Use the shell over telnet as somebody at a keyboard would."""
        telnet = Connection(self, 23)
        telnet.wait_for(b"Password: ")
        telnet.send(PASSWORD + b"\r\n")
        telnet.wait_for(b"msh> ")
        # The size of the window, 100 columns and 30 rows.
        telnet.send(b"\xff\xfb\x1f\xff\xfa\x1f\0\x64\0\x1e\xff\xf0")
        for command, answer in {
                "ls": b"www/\r\nhello.txt\r\nMantOS/\r\nbin/\r\ntmp/\r\n", "cat /HELLO.txt": b"Hello\r\n",
                "hello": b"Hello from MantOS!\r\n", "cd www": b"", "pwd": b"/www\r\n",
                "nothing": b"Executable not found\r\n",
                "settings get keyboard.layout": b"de\r\n",
                # The settings are part of the image.
                "settings set network.time none":
                    b"settings: cannot write /MantOS/conf/network.yml\r\n",
                "cp /bin/hello /tmp/copy": b"", "/tmp/copy": b"Hello from MantOS!\r\n",
                "rm /tmp/copy": b"", "ls /tmp": b"",
                "demo worker 1 1 40000": b"",
                "worker heap 7 100": b""}.items():
            telnet.send(command.encode() + b"\r\n")
            output = telnet.wait_for(b"msh> ")
            if command.startswith("worker heap"):
                assert b"heap ok bytes=" in output, (command, output)
            elif command.startswith("worker pack"):
                assert b"pack ok 102400 -> " in output, (command, output)
            else:
                assert output == command.encode() + b"\r\n" + answer + b"msh> ", (command, output)
        for count in (8, 50):
            telnet.send(f"worker threads {count}\r\n".encode())
            output = telnet.wait_for(b"msh> ")
            assert b"threads-ok" in output and b"threads-failed" not in output, output
            print(f"PI THREADS {count}: ok")
        if self.sessions == 0:
            telnet.send(b"worker race\r\n")
            output = telnet.wait_for(b"msh> ")
            assert b"race-ok" in output and b"race-failed" not in output, output
            print("PI RACE: ok")
            for command, expected in (
                (b"worker pipe", b"pipe-threads-ok"),
                (b"worker wait-threads", b"wait-threads-ok"),
                (b"worker message-threads", b"message-threads-ok"),
                (b"worker udp-threads", b"udp-threads-ok"),
            ):
                telnet.send(command + b"\r\n")
                output = telnet.wait_for(b"msh> ")
                assert expected in output, output
            print("PI PIPE/WAIT THREADS: ok")
        for command, expected in (
            (b"threads-fault", b"Program stopped by a fault"),
            (b"stack-overflow", b"Program stopped by a fault"),
            (b"threads-exit", b"Program ended with status 7"),
        ):
            telnet.send(b"worker " + command + b"\r\n")
            output = telnet.wait_for(b"msh> ")
            assert expected in output, output
        for _ in range(2):
            telnet.send(b"worker pack 102400\r\n")
            output = telnet.wait_for(b"msh> ")
            assert b"pack ok 102400 -> " in output, output
        # Leave a stopped-process line in the kernel log for the log command below.
        telnet.send(b"worker fault\r\n")
        output = telnet.wait_for(b"msh> ")
        assert b"Program stopped by a fault" in output, output
        if self.sessions == 0:
            telnet.send(b"cd /\r\n")
            telnet.wait_for(b"msh> ")
            telnet.send(b"ls | grep txt\r\n")
            output = telnet.wait_for(b"msh> ")
            assert b"hello.txt" in output.lower() and b"bin/" not in output.lower(), output
            telnet.send(b"cat /HELLO.txt > /tmp/pipe.txt\r\n")
            telnet.wait_for(b"msh> ")
            telnet.send(b"cat /tmp/pipe.txt >> /tmp/pipe.txt\r\n")
            telnet.wait_for(b"msh> ")
            telnet.send(b"cat < /tmp/pipe.txt\r\n")
            output = telnet.wait_for(b"msh> ")
            assert output.count(b"Hello\r\n") == 2, output
            telnet.send(b"cat /tmp/missing > /tmp/error.txt\r\n")
            output = telnet.wait_for(b"msh> ")
            assert b"Could not read file" in output, output
            telnet.send(b"cat /tmp/error.txt\r\n")
            output = telnet.wait_for(b"msh> ")
            assert b"Could not read file" not in output, output
            telnet.send(b"ls /missing | grep x > /tmp/ls-error.txt\r\n")
            output = telnet.wait_for(b"msh> ")
            assert b"Could not list directory" in output, output
            telnet.send(b"cat /tmp/ls-error.txt\r\n")
            output = telnet.wait_for(b"msh> ")
            assert b"Could not list directory" not in output, output
            telnet.send(b"worker write-keep\r\n")
            telnet.wait_for(b"msh> ")
            telnet.send(b"cat < /tmp/large.bin | cat > /tmp/copy.bin\r\n")
            telnet.wait_for(b"msh> ")
            checksum = 0x811C9DC5
            for _ in range(1024 * 1024):
                checksum = ((checksum ^ 37) * 0x01000193) & 0xFFFFFFFF
            telnet.send(f"worker verify /tmp/copy.bin 1048576 {checksum}\r\n".encode())
            output = telnet.wait_for(b"msh> ")
            assert b"verify-ok" in output, output
            telnet.send(b"cat < /tmp/large.bin | grep x\r\n")
            output = telnet.wait_for(b"msh> ")
            assert b"grep: line is too long" in output, output
            for _ in range(50):
                telnet.send(b"ls|grep txt\r\n")
                telnet.wait_for(b"msh> ")
            telnet.send(b"load 1 100 | cat\r\n")
            telnet.send(b"\x03")
            output = telnet.wait_for(b"msh> ")
            assert b"^C" in output, output
            for path in ("/tmp/copy.bin", "/tmp/large.bin", "/tmp/pipe.txt", "/tmp/error.txt", "/tmp/ls-error.txt"):
                telnet.send(f"rm {path}\r\n".encode())
                telnet.wait_for(b"msh> ")
            telnet.send(b"messages test\r\n")
            output = telnet.wait_for(b"msh> ")
            assert b"messages-test ok" in output, output
            print(output.decode("utf-8", "replace"))
            self.module_recovery(telnet)
        telnet.send(b"load 1 100\r\n")
        telnet.wait_for(b"load 1 100\r\n")
        telnet.send(b"\x03")
        assert telnet.wait_for(b"msh> ").startswith(b"^C"), "Ctrl+C did not end the program"
        if self.sessions == 0:
            telnet.send(b"ping -c 0 192.168.178.36\r\n")
            telnet.wait_for(b"Reply from ")
            telnet.send(b"\x03")
            output = telnet.wait_for(b"msh> ")
            assert b"Summary:" in output and b"^C" in output, output
            assert re.search(rb"\d+\.\d{2} ms", output), output
            print(output.decode("utf-8", "replace"))
        telnet.send(b"date\r\n")
        date_output = telnet.wait_for(b"msh> ")
        assert re.search(rb"\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2} UTC", date_output), date_output
        telnet.send(b"ps\r\n")
        processes = telnet.wait_for(b"msh> ")
        assert processes.count(b" msh\r\n") == 1 and b" telnetd\r\n" in processes, processes
        telnet.send(b"log\r\n")
        log = telnet.wait_for(b"msh> ")
        assert b"Process" in log and b"stopped" in log, log
        assert b"/MantOS/conf/startup.yml: /bin/hello ended after" in log, log
        assert re.search(rb"\[\s*\d+\.\d{2}\] ", log), log
        assert PASSWORD not in log, "a password reached the kernel log"
        assert b"kernel stack nearly full" not in log, log
        # Every second session ends without a goodbye.
        if self.sessions % 2:
            telnet.send(b"exit\r\n")
            while not telnet.ended:
                telnet.receive()
        telnet.close()
        self.sessions += 1


class Connection:
    """The neighbor's end of one TCP connection."""

    def __init__(self, neighbor, port):
        self.neighbor, self.port, self.local = neighbor, port, next(neighbor.ports)
        self.sequence, self.expected, self.confirmed = 1000, 0, 0
        self.data, self.ended = b"", False
        # Ask again, as others do: the server may not have started yet.
        neighbor.link.settimeout(0.5)
        for _ in range(40):
            self.segment(SYN)
            try:
                number, _, flags, _ = self.next_segment()
                break
            except TimeoutError:
                pass
        else:
            raise AssertionError(f"nobody listens on port {port}")
        neighbor.link.settimeout(30)
        assert flags == SYN | ACK, flags
        self.sequence += 1
        self.expected = number + 1 & 0xFFFFFFFF
        self.segment(ACK)

    @staticmethod
    def pseudo(source, target, segment):
        return source + target + struct.pack(">HH", 6, len(segment)) + segment

    def segment(self, flags, data=b""):
        segment = struct.pack(">HHIIBBHHH", self.local, self.port, self.sequence, self.expected,
                              0x50, flags, 8192, 0, 0) + data
        value = checksum(self.pseudo(NEIGHBOR, PI, segment))
        self.neighbor.send_ip(6, segment[:16] + struct.pack(">H", value) + segment[18:])

    def next_segment(self):
        while True:
            segment = self.neighbor.receive_ip(6)
            assert checksum(self.pseudo(PI, NEIGHBOR, segment)) == 0, "wrong TCP checksum"
            source, target, number, confirmed, offset, flags = struct.unpack(">HHIIBB", segment[:14])
            if (source, target) == (self.port, self.local):
                assert flags & 4 == 0, f"port {self.port}: the Pi closed the connection"
                return number, confirmed, flags, segment[(offset >> 4) * 4:]

    def receive(self):
        number, confirmed, flags, data = self.next_segment()
        self.confirmed = max(self.confirmed, confirmed)
        if number == self.expected:
            self.data += data
            self.expected = number + len(data) + (flags & FIN) & 0xFFFFFFFF
            self.ended = bool(flags & FIN)
        if data or flags & FIN:
            self.segment(ACK)

    def send(self, data):
        self.segment(PUSH | ACK, data)
        self.sequence += len(data)
        while self.confirmed < self.sequence:
            self.receive()

    def wait_for(self, text):
        """Take what arrives until some text, without the telnet commands."""
        while text not in self.data:
            assert not self.ended, f"the connection ended after {self.data!r}"
            self.receive()
        end = self.data.index(text) + len(text)
        taken, self.data = self.data[:end], self.data[end:]
        return re.sub(rb"\xff[\xfb-\xfe].", b"", taken, flags=re.S)

    def close(self):
        self.segment(FIN | ACK)


def card_root():
    """Where arm_build.py writes the program folders for the card."""
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "kernel/arm/rust/target"))
    return target.resolve() / "kernel/card"


def program_folders():
    folders = sorted((card_root() / "MantOS/programs").glob("*"))
    assert folders, f"no programs for the card in {card_root()}"
    return folders


def make_card(path, folders, modules=None, damaged=False):
    """A 128 MiB SD card whose p3 holds the program folders.

    With `modules`, the folder of the built programs, p3 also holds the test
    module as current and fallback; `damaged` spoils the current one.
    """
    size, start = 128 * 1024 * 1024, 2048
    mbr = bytearray(512)
    entry = 446 + 2 * 16
    mbr[entry + 4] = 0x0c
    struct.pack_into("<2I", mbr, entry + 8, start, size // 512 - start)
    mbr[510:512] = b"\x55\xaa"
    with path.open("wb") as stream:
        stream.write(mbr)
        stream.truncate(size)
    subprocess.run(["mkfs.fat", "--mbr=n", "-F", "32", "-s", "2", f"--offset={start}", "-S", "512",
                    str(path)], check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    volume = f"{path}@@{start * 512}"
    subprocess.run(["mmd", "-i", volume, "::MantOS", "::MantOS/programs"], check=True)
    for folder in folders:
        subprocess.run(["mcopy", "-s", "-i", volume, str(folder), "::MantOS/programs/"], check=True)
    if modules:
        subprocess.run(["mmd", "-i", volume, "::MantOS/kernel"], check=True)
        for name in "current", "fallback":
            module = (modules / f"testmodule-{name}").read_bytes()
            manifest = path.with_name("modules.yml")
            manifest.write_text(f"version: v1\nmodules:\n  test-module:\n    size: {len(module)}\n"
                                f"    sha256: {hashlib.sha256(module).hexdigest()}\n", newline="\n")
            binary = path.with_name("test-module")
            if damaged and name == "current":
                module = module[:-1] + bytes((module[-1] ^ 1,))
            binary.write_bytes(module)
            subprocess.run(["mmd", "-i", volume, f"::MantOS/kernel/{name}"], check=True)
            subprocess.run(["mcopy", "-i", volume, str(manifest), str(binary),
                            f"::MantOS/kernel/{name}/"], check=True)
    return path


def check_card_only_read(machine):
    """Reset, identification, selection, four data lines (55, 6) and reads with
    one (17) or many sectors (18, 12). Nothing else."""
    commands = {int(number) for number in re.findall(r"CMD(\d+)", machine.trace.read_text())}
    assert commands <= {0, 2, 3, 6, 7, 8, 9, 12, 17, 18, 41, 55}, commands
    return commands


class System(Machine):
    def __init__(self, qemu, image, tree, directory, neighbor=None, keyboard=False, real_time=False,
                 storage=None, card=None):
        extra = ("-serial", f"unix:{neighbor.path}") if neighbor else ()
        if keyboard:
            extra += ("-device", "usb-kbd")
        if storage:
            # QEMU ends with `usb_packet_is_inflight` if the driver stops a channel while
            # the stick still works, and a flush of the image on a busy PC takes long
            # enough for that. The image is thrown away, so it is never flushed.
            extra += ("-drive", f"if=none,id=stick,format=raw,cache=unsafe,file={storage}",
                      "-device", "usb-storage,id=stick,drive=stick")
        # The keyboard of QEMU follows the real time, and hashing a password would take
        # too long in the slow virtual time.
        real_time = real_time or keyboard or neighbor or storage
        serial = f"file:{directory / 'usb-serial.log'}" if storage and not neighbor else "null"
        # None: a card with the built programs. False: no card.
        if card is None:
            card = make_card(directory / "card.img", program_folders())
        super().__init__(qemu, image, tree, card or None, directory, result="SYSTEM_RESULT", extra=extra,
                         serial=serial, icount=None if real_time else ICOUNT)
        self.dump = directory / "screen.bin"

    def screen(self):
        """The display, or None while a picture is on its way to it."""
        self.call("stop")
        sending = self.word(self.symbol("SCREEN_SENDING"))
        self.call("pmemsave", val=self.symbol("SCREEN_SHOWN"), size=SIZE * SIZE * 2,
                  filename=str(self.dump))
        self.call("cont")
        return None if sending else struct.unpack(f"<{SIZE * SIZE}H", self.dump.read_bytes())


def seconds(clock):
    hours, minutes, rest = clock.split(":")
    return int(hours) * 3600 + int(minutes) * 60 + int(rest)


def check_status(qemu, image, tree, directory, pictures):
    """Watch the display until the time is over."""
    neighbor = Neighbor(directory)
    neighbor.thread.start()
    machine = System(qemu, image, tree, directory, neighbor)
    seen, busiest, last, clock, complete = set(), 0, -1, None, 0
    connected = busy_network = 0
    try:
        deadline = time.monotonic() + 180
        while not (result := machine.word(machine.result)):
            assert time.monotonic() < deadline, f"stuck at {clock}"
            assert not neighbor.error, f"{neighbor.error} at {clock}"
            # Each picture stops the machine. Without a pause it runs at a third of its speed.
            time.sleep(0.1)
            pixels = machine.screen()
            if pixels is None or not any(pixels):
                continue
            lines, programs = read_picture(pixels)
            complete_frame = (
                lines["header"].split() == ["ID", "PROGRAM", "STATE", "CPU"]
                and not lines["title"].startswith("???")
                and len(lines["title"].split()) >= 2
                and bool(lines["cpu"].split())
                and len(lines["network"].split()) >= 3
                and all(not line.strip() or len(line.split()) == 4 for line in programs)
                and "?" not in lines["title"] + lines["cpu"][-4:] + "".join(programs)
            )
            if not complete_frame:
                continue
            clock = lines["title"].split()[1]
            if seconds(clock) == last:
                continue
            last = seconds(clock)
            if pictures and last // 30 not in {int(path.stem) // 30 for path in pictures.glob("*.png")}:
                save_png(pictures / f"{last:03}.png", pixels)
            complete += 1
            for line in programs:
                assert len(line.split()) == 4, f"{clock}: {programs}"
                number, name, state, share = line.split()
                seen.add((name, state))
                assert int(share.rstrip("%")) <= 100
            busiest = max(busiest, int(lines["cpu"].split()[-1].rstrip("%")))
            network = lines["network"].split()
            if network[1] == ".".join(map(str, PI)):
                connected += 1
                busy_network += network[2] != "0/s"
        assert result == PASSED, f"stopped at {clock} with result {result:#x}"
    finally:
        neighbor.stopping = True
        machine.process.kill()
    print(f"      {neighbor.pings} pings, {neighbor.pages} pages, "
          f"{neighbor.sessions} shells, {complete} pictures")
    assert neighbor.error is None, neighbor.error
    assert connected >= complete - 3, f"connected in {connected} of {complete} pictures"
    assert min(neighbor.pages, neighbor.sessions, busy_network) >= 4, "the network was too quiet"
    assert last >= 58, f"the last picture is from {clock}"
    assert complete >= 30, f"only {complete} complete pictures"
    for name in ("status", "webserver", "telnetd", "msh", "load", "worker", "parent", "hello"):
        assert name in {program for program, _ in seen}, f"{name} was never shown: {seen}"
    assert {("load", "running"), ("worker", "ended")} <= seen, seen
    assert busiest >= 95, f"two full loads showed only {busiest}%"


def check_without_adapter(qemu, image, tree, directory):
    """Everything else works although QEMU has no network chip."""
    machine = System(qemu, image, tree, directory)
    last, programs = 0, set()
    try:
        deadline = time.monotonic() + 120
        while last < 40:
            assert time.monotonic() < deadline, f"stuck after {last} seconds"
            assert not (result := machine.word(machine.result)), result
            pixels = machine.screen()
            if pixels is None or not any(pixels):
                continue
            lines, listed = read_picture(pixels)
            last = seconds(lines["title"].split()[1])
            assert lines["network"].split() == ["NET", "no", "adapter"], lines
            programs |= {line.split()[1] for line in listed}
    finally:
        machine.process.kill()
    assert {"status", "webserver", "load", "worker"} <= programs, programs


def check_usb_diagnosis(qemu, image, tree, directory):
    """The board-only overlay becomes readable when no USB network starts."""
    machine = System(qemu, image, tree, directory, real_time=True)
    try:
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline:
            assert not machine.word(machine.result), "the diagnostic image stopped"
            pixels = machine.screen()
            if pixels and any(pixels):
                lines = [read_line(pixels, y) for y in range(0, SIZE, 16)]
                if any("controller" in line or "restart" in line for line in lines):
                    return
            time.sleep(0.2)
        raise AssertionError("USB diagnostic text did not appear")
    finally:
        machine.process.kill()


def check_usb_storage(qemu, image, tree, directory):
    """A diagnostic reads, replaces and reads back the middle USB-stick sector."""
    stick = directory / "stick.img"
    sectors = 16
    with stick.open("wb") as stream:
        stream.truncate(sectors * 512)
        stream.seek(0)
        stream.write(b"MANTOS USB STICK".ljust(512, b"\0"))
    before = stick.read_bytes()
    middle = sectors // 2
    pattern = bytes((index * 37) & 0xff ^ 0xa5 for index in range(512))
    expected = before[:middle * 512] + pattern + before[(middle + 1) * 512:]
    machine = System(qemu, image, tree, directory, storage=stick)
    try:
        deadline = time.monotonic() + 30
        while not (result := machine.word(machine.symbol("USB_STORAGE_DIAGNOSTIC"))):
            if time.monotonic() >= deadline:
                log = directory / "usb-serial.log"
                text = log.read_text(errors="replace")[-4000:] if log.exists() else "no serial log"
                pixels = machine.screen()
                lines = [] if pixels is None else [read_line(pixels, y, 0) for y in range(0, SIZE, 16)]
                raise AssertionError(f"USB-storage diagnostic did not finish\n{text}\n{lines}")
            time.sleep(0.1)
        if result != 1:
            log = directory / "usb-serial.log"
            text = log.read_text(errors="replace")[-4000:] if log.exists() else "no serial log"
            raise AssertionError(f"USB-storage diagnostic result {result}\n{text}")
    finally:
        machine.process.kill()
    after = stick.read_bytes()
    assert len(before) == len(after) == sectors * 512
    assert after == expected, "the USB image differs outside or inside the test sector"
    print(f"      USB image {len(before)} -> {len(after)} bytes; middle sector {middle} changed")


def make_usb_fat32(path):
    """A disposable 64 MiB stick with exactly one FAT32 MBR partition."""
    size = 64 * 1024 * 1024
    start = 8
    with path.open("wb") as stream:
        stream.truncate(size)
    mbr = bytearray(512)
    mbr[446 + 4] = 0x0c
    struct.pack_into("<I", mbr, 446 + 8, start)
    struct.pack_into("<I", mbr, 446 + 12, size // 512 - start)
    mbr[510:512] = b"\x55\xaa"
    with path.open("r+b") as stream:
        stream.write(mbr)
    subprocess.run(["mkfs.fat", "--mbr=n", "-F", "32", "--offset=8", "-S", "512", str(path)],
                   check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)


class StickUser(Neighbor):
    """Uses `/usb` through msh, once per start of the machine."""

    def __init__(self, directory, session):
        super().__init__(directory)
        self.session = session

    def run(self):
        try:
            self.login()
            self.wait_for_stick(True)
            self.session(self)
        except Exception as error:
            self.error = f"{type(error).__name__}: {error}"

    def login(self):
        self.link, _ = self.server.accept()
        self.link.settimeout(60)
        self.resolve()
        self.telnet = Connection(self, 23)
        self.telnet.wait_for(b"Password: ")
        self.telnet.send(PASSWORD + b"\r\n")
        self.telnet.wait_for(b"msh> ")

    def command(self, text):
        self.telnet.send(text.encode() + b"\r\n")
        output = self.telnet.wait_for(b"msh> ").decode("utf-8", "replace")
        return output.removeprefix(text + "\r\n").removesuffix("msh> ")

    def expect(self, text, answer):
        output = self.command(text)
        assert output == answer, f"{text}: {output!r} instead of {answer!r}"

    def wait_for_stick(self, present):
        deadline = time.monotonic() + 40
        while ("usb/\r\n" in self.command("ls /")) != present:
            assert time.monotonic() < deadline, f"the stick is not {'there' if present else 'gone'}"
            time.sleep(0.3)


class SdUser(StickUser):
    """The same shell session, without a stick to wait for."""

    def run(self):
        try:
            self.login()
            self.session(self)
        except Exception as error:
            self.error = f"{type(error).__name__}: {error}"


def check_usb_files(qemu, image, tree, directory):
    """Files on a stick: several users at once, Ctrl+C, a restart, and pulling it out."""
    stick = directory / "stick.img"
    make_usb_fat32(stick)
    subprocess.run(["mcopy", "-i", f"{stick}@@4096", build_large_program("largetest"), "::/largetest"],
                   check=True)
    size = 1024 * 1024
    total = 0x811C9DC5
    for _ in range(size):
        total = ((total ^ 37) * 0x01000193) & 0xFFFFFFFF
    times = {}

    def first(user):
        user.expect("mkdir /usb/dir", "")
        user.expect("cat /HELLO.txt > /usb/dir/hello.txt", "")
        user.expect("cat /HELLO.txt >> /usb/dir/hello.txt", "")
        user.expect("cat < /usb/dir/hello.txt", "Hello\r\nHello\r\n")
        detailed = user.command("ls -l /usb/dir")
        assert re.search(r"(?:\d{4}-\d{2}-\d{2} \d{2}:\d{2}|unknown) hello\.txt", detailed), detailed
        user.expect("cat /HELLO.txt > /usb/gone.txt", "")
        user.expect("rm /usb/gone.txt", "")
        # A program of several MiB, with 100 arguments.
        started = time.monotonic()
        user.expect("cat < /usb/largetest > /tmp/largetest", "")
        user.expect("/tmp/largetest /tmp/largetest", "largetest ok\r\n")
        times["large program"] = time.monotonic() - started
        user.expect("rm /tmp/largetest", "")
        user.command("worker write-keep")
        long_name = "/usb/A-rather-long-name.text"
        user.expect(f"mv /usb/dir/hello.txt {long_name}", "")
        user.expect("ls /usb/dir", "")
        user.expect(f"cat {long_name}", "Hello\r\nHello\r\n")
        # Only within the stick: neither file may move or vanish.
        assert "could not rename" in user.command(f"mv {long_name} /tmp/moved")
        assert "could not rename" in user.command("mv /tmp/large.bin /usb/moved")
        assert "moved" not in user.command("ls /usb") + user.command("ls /tmp")
        user.expect(f"mv {long_name} /usb/dir/hello.txt", "")
        started = time.monotonic()
        user.expect("cat < /tmp/large.bin > /usb/large.bin", "")
        times["write"] = time.monotonic() - started
        # Both ends use the stick, and the later programs start while the first one reads it.
        user.expect("cat < /usb/large.bin | cat | cat | cat > /usb/copy.bin", "")
        user.expect("cp /usb/large.bin /usb/cp.bin", "")
        for name in "large", "copy", "cp":
            user.expect(f"worker verify /usb/{name}.bin {size} {total}", "verify-ok\r\n")
        # Ctrl+C in the middle of a copy leaves the volume usable.
        user.telnet.send(b"cat < /usb/large.bin | cat > /usb/cut.bin\r\n")
        time.sleep(0.4)
        user.telnet.send(b"\x03")
        assert b"^C" in user.telnet.wait_for(b"msh> "), "Ctrl+C did not end the copy"
        user.expect("rm /usb/cut.bin", "")
        user.expect("rm /usb/copy.bin", "")
        user.expect("rm /usb/cp.bin", "")
        user.expect("ls /usb/dir", "hello.txt\r\n")
        # Its record is freed when the next program starts. The display has a shell, too.
        user.expect("hello", "Hello from MantOS!\r\n")
        processes = user.command("ps")
        assert processes.count(" msh\r\n") == 2, f"a killed program is left: {processes}"

    def second(user):
        user.expect("cat /usb/dir/hello.txt", "Hello\r\nHello\r\n")
        started = time.monotonic()
        user.expect(f"worker verify /usb/large.bin {size} {total}", "verify-ok\r\n")
        times["read"] = time.monotonic() - started
        user.machine.call("device_del", id="stick")
        user.wait_for_stick(False)
        assert "Could not" in user.command("cat /usb/dir/hello.txt")
        user.expect("cat /HELLO.txt", "Hello\r\n")

    for number, session in enumerate((first, second)):
        place = directory / str(number)
        place.mkdir()
        user = StickUser(place, session)
        user.thread.start()
        user.machine = System(qemu, image, tree, place, user, storage=stick)
        try:
            user.thread.join(300)
            assert not user.thread.is_alive(), "the session did not end"
            assert user.error is None, user.error
        finally:
            user.machine.process.kill()
            user.machine.process.wait()
    partition = directory / "partition.img"
    with stick.open("rb") as source, partition.open("wb") as destination:
        source.seek(8 * 512)
        shutil.copyfileobj(source, destination)
    checked = subprocess.run(["fsck.fat", "-n", str(partition)],
                             stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    assert checked.returncode == 0, f"fsck.fat: {checked.stdout}"
    content = subprocess.run(["mtype", "-i", str(partition), "::dir/hello.txt"],
                             check=True, stdout=subprocess.PIPE).stdout
    assert content == b"Hello\nHello\n", content
    print(f"      4 MiB written in {times['write']:.1f} s, 1 MiB read in {times['read']:.1f} s, "
          f"a program of 3 MiB copied and run twice in {times['large program']:.1f} s")


def run_card_session(qemu, image, tree, directory, card, session):
    """A shell session on a system with this card, which must not change."""
    before = hashlib.sha256(card.read_bytes()).digest()
    user = SdUser(directory, session)
    user.thread.start()
    user.machine = System(qemu, image, tree, directory, user, card=card)
    try:
        user.thread.join(300)
        assert not user.thread.is_alive(), "the session did not end"
        assert user.error is None, user.error
        assert {6, 12, 17, 18} <= check_card_only_read(user.machine)
    finally:
        user.machine.process.kill()
        user.machine.process.wait()
    assert hashlib.sha256(card.read_bytes()).digest() == before, "the card changed"


def check_sd_modules(qemu, image, tree, directory, programs, card_kind):
    """Modules come from the SD card, beside the programs."""
    card = make_card(directory / "sd.img", program_folders(),
                     None if card_kind == "missing" else programs, card_kind == "damaged")

    def session(user):
        if card_kind == "good":
            assert "read slowly" not in user.command("log")
            user.module_recovery(user.telnet, "/MantOS/kernel/current/test-module")
        elif card_kind == "damaged":
            deadline = time.monotonic() + 20
            while "fallback" not in (output := user.command("messages module-call version")):
                assert time.monotonic() < deadline, output
                time.sleep(0.2)
            assert "sd: current not used: ChecksumMismatch" in user.command("log")
        else:
            assert "test-module off" in user.command("module")

    run_card_session(qemu, image, tree, directory, card, session)


def check_damaged_programs(qemu, image, tree, directory, folder):
    """A damaged or missing file leaves out only that program."""
    card = make_card(directory / "sd.img", [folder])
    volume = f"{card}@@{2048 * 512}"
    place = f"::MantOS/programs/{folder.name}"
    content = (folder / "hello").read_bytes()
    damaged = directory / "hello"
    damaged.write_bytes(content[:-1] + bytes((content[-1] ^ 1,)))
    subprocess.run(["mcopy", "-o", "-i", volume, str(damaged), f"{place}/hello"], check=True)
    subprocess.run(["mdel", "-i", volume, f"{place}/top"], check=True)

    def session(user):
        listed = user.command("ls /bin").split()
        assert "msh" in listed and "webserver" in listed, listed
        assert "hello" not in listed and "top" not in listed, listed
        log = user.command("log")
        assert "programs: hello not used: its SHA-256 is wrong" in log, log
        assert "programs: top not used: the file is not there" in log, log

    run_card_session(qemu, image, tree, directory, card, session)


class CardlessNeighbor(Neighbor):
    """Only pings: without its programs the system has no server."""

    def run(self):
        try:
            self.link, _ = self.server.accept()
            self.link.settimeout(2)
            while not self.stopping:
                try:
                    self.resolve()
                    self.ping()
                except TimeoutError:
                    pass
                time.sleep(0.5)
        except Exception as error:
            if not self.stopping:
                self.error = f"{type(error).__name__}: {error}"


def check_without_programs(qemu, image, tree, directory, card_kind):
    """Without a card, or with a card without programs, the network answers and
    the run ends as usual."""
    card = False
    if card_kind == "empty":
        card = make_card(directory / "sd.img", [])
    neighbor = CardlessNeighbor(directory)
    neighbor.thread.start()
    machine = System(qemu, image, tree, directory, neighbor, card=card)
    try:
        deadline = time.monotonic() + 180
        shown = False
        while not (result := machine.word(machine.result)):
            assert time.monotonic() < deadline, "the run did not end"
            assert not neighbor.error, neighbor.error
            if not shown and (pixels := machine.screen()) and any(pixels):
                lines = [read_line(pixels, y) for y in range(0, SIZE, 16)]
                shown = any("Programs are missing" in line for line in lines)
            time.sleep(0.2)
        assert result == PASSED, f"stopped with result {result:#x}"
        assert shown, "the display did not say that programs are missing"
        assert neighbor.pings >= 5, f"only {neighbor.pings} pings were answered"
        check_card_only_read(machine)
    finally:
        neighbor.stopping = True
        machine.process.kill()
        machine.process.wait()


def check_sd_speed(qemu, image, tree, directory):
    """Every setting reads the data of the card, which gets reading commands only."""
    # The programs lie at the front of p3; the measured sectors are free behind them.
    card = make_card(directory / "sd.img", program_folders())
    data = os.urandom(512 * 512)
    with card.open("r+b") as stream:
        stream.seek(32768 * 512)
        stream.write(data)
    before = hashlib.sha256(card.read_bytes()).digest()

    def session(user):
        deadline = time.monotonic() + 30
        while "sdspeed: done" not in (log := user.command("log")):
            assert time.monotonic() < deadline, log
            time.sleep(0.5)
        print("\n".join("      " + line for line in log.splitlines() if "sdspeed" in line))
        assert "sdspeed: done, 7/7 settings" in log, log
        assert f"crc32 {zlib.crc32(data):08x}" in log, log

    user = SdUser(directory, session)
    user.thread.start()
    user.machine = System(qemu, image, tree, directory, user, card=card)
    try:
        user.thread.join(300)
        assert not user.thread.is_alive(), "the session did not end"
        assert user.error is None, user.error
        commands = {int(number) for number in re.findall(r"CMD(\d+)", user.machine.trace.read_text())}
        assert commands <= {0, 2, 3, 6, 7, 8, 9, 12, 17, 18, 41, 55}, commands
        assert {6, 12, 17, 18} <= commands, commands
    finally:
        user.machine.process.kill()
        user.machine.process.wait()
    assert hashlib.sha256(card.read_bytes()).digest() == before, "the card changed"


def check_shell(qemu, image, tree, directory, keys=""):
    """The shell on the display takes what is typed on a USB keyboard."""
    machine = System(qemu, image, tree, directory, keyboard=True)

    def wait_for(expected):
        deadline = time.monotonic() + 30
        lines = None
        while lines != expected:
            assert time.monotonic() < deadline, f"{lines} instead of {expected}"
            time.sleep(0.2)
            if pixels := machine.screen():
                lines = [read_line(pixels, y, 0).rstrip() for y in range(0, SIZE, 16)]
                while lines and not lines[-1]:
                    lines.pop()

    try:
        wait_for(["msh>"])
        if keys:
            for key in [*keys, "ret"]:
                machine.call("human-monitor-command", **{"command-line": f"sendkey {key} 60"})
                time.sleep(0.2)
            wait_for([f"msh> {keys}", "Hello from MantOS!", "msh>"])
    finally:
        machine.process.kill()


def check_restart(qemu, image, tree, directory):
    """A requested unlimited run records success and resets through the PM block."""
    machine = System(qemu, image, tree, directory, keyboard=True)
    try:
        deadline = time.monotonic() + 40
        lines = None
        while lines != ["msh>"]:
            assert time.monotonic() < deadline, f"{lines} instead of the shell prompt"
            time.sleep(0.2)
            if pixels := machine.screen():
                lines = [read_line(pixels, y, 0).rstrip() for y in range(0, SIZE, 16)]
                while lines and not lines[-1]:
                    lines.pop()
        for key in [*"restart", "ret"]:
            machine.call("human-monitor-command", **{"command-line": f"sendkey {key} 60"})
            time.sleep(0.2)
        deadline = time.monotonic() + 40
        while machine.word(machine.result) != PASSED:
            assert time.monotonic() < deadline, "restart did not record a passed result"
            time.sleep(0.05)
        assert machine.word(0x2010001C) & 0x20, "no watchdog full-reset request"
    finally:
        machine.process.kill()
    print("      restart result=passed, watchdog reset observed")


def check_hang(qemu, image, tree, directory):
    """The watchdog is refreshed for ever, but not if the USB thread or the kernel hangs."""
    step = r"\S*11usb_service5round\S*"
    for name, code in (("healthy", ()), ("USB thread loops", (0xEAFFFFFE,)),
                       ("kernel loops without interrupts", (0xF10C00C0, 0xEAFFFFFE))):
        place = directory / name.replace(" ", "-")
        place.mkdir()
        changed = shutil.copy(image, place / image.name)
        shutil.copy(image.with_suffix(".elf"), place)
        machine = System(qemu, Path(changed), tree, place)
        at = machine.symbol(step)
        machine.process.kill()
        raw = bytearray(image.read_bytes())
        raw[at - 0x8000:at - 0x8000 + 4 * len(code)] = struct.pack(f"<{len(code)}I", *code)
        Path(changed).write_bytes(raw)
        machine = System(qemu, Path(changed), tree, place)
        try:
            deadline = time.monotonic() + 60
            # Reading the programs takes a part of this time, and a hang must then
            # still be long enough ago.
            while (now := machine.word(TIMER)) < 75_000_000:
                assert time.monotonic() < deadline, f"{name}: the clock stands still at {now}"
                time.sleep(0.1)
            fed = machine.word(machine.last_feed)
        finally:
            machine.process.kill()
        expired = now - fed > WATCHDOG_SECONDS * 1_000_000
        assert expired == bool(code), f"{name}: refreshed {(now - fed) / 1e6:.1f} s ago"
        print(f"      {name}: at {now / 1e6:.0f} s last refreshed at {fed / 1e6:.1f} s")


def check_failure(qemu, image, tree, directory, expected):
    machine = System(qemu, image, tree, directory)
    try:
        deadline = time.monotonic() + 60
        while not (result := machine.word(machine.result)):
            assert time.monotonic() < deadline, "the failure was not noticed"
            time.sleep(0.05)
    finally:
        machine.process.kill()
    assert result == expected, f"result {result:#x}, expected {expected}"


def main():
    global PASSWORD
    PASSWORD = os.environ.get("MANTOS_PASSWORD", secrets.token_hex(16)).encode()
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--qemu", default="qemu-system-arm")
    parser.add_argument("--dtb", type=Path, help="device tree captured from the board")
    parser.add_argument("--pictures", type=Path, help="save a picture every 30 seconds here")
    parser.add_argument("--address", default="192.168.178.36/24",
                        help="address or 'dhcp' in the image for the board; the emulated network keeps its own")
    parser.add_argument("--shell", action="store_true",
                        help="the last image, for the board, shows a shell instead of the status")
    parser.add_argument("--usb-diagnosis", action="store_true",
                        help="the last image, for the board, shows USB diagnostics if the network fails")
    parser.add_argument("--test-modules", action="store_true",
                        help="the last image, for the board, has the test module")
    parser.add_argument("--sd-speed", action="store_true",
                        help="the last image, for the board, measures how fast the SD card is read")
    parser.add_argument("--seconds", default="60",
                        help="how long the last image, for the board, runs")
    parser.add_argument("--only", help="run only scenarios containing this text")
    args = parser.parse_args()
    if args.pictures:
        args.pictures.mkdir(parents=True, exist_ok=True)
        for old in args.pictures.glob("*.png"):
            old.unlink()
    tree = args.dtb.read_bytes() if args.dtb else device_tree()
    # Only the programs of the builds below belong on the cards.
    shutil.rmtree(card_root(), ignore_errors=True)

    def keep(image, name):
        """The next image would replace this one."""
        for suffix in ".elf", ".bin":
            shutil.copy(image.with_suffix(suffix), image.with_name(name + suffix))
        return image.with_name(name + ".bin")

    shell = keep(build("--serial-network", *SHELL), "mantos-shell-serial")
    networked = keep(build("--serial-network", "--test-modules", "--startup", *STARTUP), "mantos-network")
    unlimited = keep(build("--seconds", "0", "--serial-network", *SHELL), "mantos-restart")
    usb_storage = keep(build("--seconds", "0", "--serial-network", "--usb-storage-write"), "mantos-usb-storage")
    sd_modules = keep(build("--serial-network", "--sd-modules", "test-module", "missing-module",
                            "--startup", *STARTUP), "mantos-sd-modules")
    sd_speed = keep(build("--serial-network", "--sd-speed", "--startup", *STARTUP),
                    "mantos-sd-speed") if args.sd_speed else None
    # Built with --test-modules above; the card gets them, the image of sd_modules does not.
    programs = networked.parent.parent / "programs"
    # The set of the normal build, without the test module.
    folder = programs.parent / "card" / re.search(
        r'folder: "([^"]+)"', (programs / "program_set.rs").read_text())[1]
    # The image for the board must be the last one; board_build.sh takes it.
    image = build("--address", args.address)
    board = [*(["--seconds", args.seconds] if args.seconds != "60" else []),
             *(["--usb-diagnosis"] if args.usb_diagnosis else []),
             *(["--test-modules"] if args.test_modules else []),
             *(["--sd-speed"] if args.sd_speed else []), *(SHELL if args.shell else [])]
    if board:
        image = keep(image, "mantos-status")
        board_image = build("--address", args.address, *board)
    symbols = read_symbols(image.with_suffix(".elf"))
    present, spi = symbols["screen_present"], symbols["screen_initialize"]
    hdmi_initialize = symbols["hdmi_initialize"]
    fail = struct.pack("<2I", 0xE3A00000, 0xE12FFF1E)  # return 0
    error = struct.pack("<2I", 0xE3A00001, 0xE12FFF1E)  # return 1
    cases = {
        "HDMI shows the header and web server": lambda path: check_hdmi(
            args.qemu, image, tree, path),
        "a refused HDMI answer leaves the system working": lambda path: check_without_adapter(
            args.qemu, patched(image, path, hdmi_initialize, fail), tree, path),
        "status shows programs and the network until the time is over":
            lambda path: check_status(args.qemu, networked, tree, path, args.pictures),
        "the system works without a network adapter":
            lambda path: check_without_adapter(args.qemu, image, tree, path),
        "the shell on the display works with a USB keyboard":
            lambda path: check_shell(args.qemu, shell, tree, path, "hello"),
        "a hanging kernel or USB thread is left to the watchdog":
            lambda path: check_hang(args.qemu, unlimited, tree, path),
        "USB stick reads and writes its raw image": lambda path: check_usb_storage(
            args.qemu, usb_storage, tree, path),
        "msh keeps files on a USB stick": lambda path: check_usb_files(
            args.qemu, unlimited, tree, path),
        "restart ends an unlimited run with a watchdog reset":
            lambda path: check_restart(args.qemu, unlimited, tree, path),
        **{f"modules from an SD card: {kind} card": lambda path, kind=kind: check_sd_modules(
            args.qemu, sd_modules, tree, path, programs, kind)
           for kind in ("good", "damaged", "missing")},
        "a damaged or missing program leaves out only that one": lambda path: check_damaged_programs(
            args.qemu, unlimited, tree, path, folder),
        **{f"the network works without programs: {kind} card":
           lambda path, kind=kind: check_without_programs(args.qemu, networked, tree, path, kind)
           for kind in ("no", "empty")},
        "a display that fails to start is reported":
            lambda path: check_failure(args.qemu, patched(image, path, spi, error), tree, path,
                                       SCREEN_STAGE),
        "a display that stops working ends the run":
            lambda path: check_failure(args.qemu, patched(image, path, present, fail), tree, path,
                                       STATUS_STAGE),
    }
    if args.sd_speed:
        cases["card speed: measured and only read"] = lambda path: check_sd_speed(
            args.qemu, sd_speed, tree, path)
    if args.only:
        cases = {name: check for name, check in cases.items() if args.only in name}
    if args.shell:
        cases["the image with the shell starts"] = lambda path: check_shell(
            args.qemu, board_image, tree, path)
    if args.usb_diagnosis:
        cases["the USB diagnostic overlay starts"] = lambda path: check_usb_diagnosis(
            args.qemu, board_image, tree, path)
    failures = 0
    for name, check in cases.items():
        with tempfile.TemporaryDirectory(prefix="mantos-system-") as directory:
            try:
                check(Path(directory))
                print(f"ok    {name}")
            except Exception as exc:
                failures += 1
                if args.pictures:
                    for picture in Path(directory).glob("*.ppm"):
                        target = args.pictures / (re.sub(r"[^A-Za-z0-9_.-]", "_", name) + ".ppm")
                        shutil.copy(picture, target)
                print(f"FAIL  {name}: {type(exc).__name__}: {exc}")
    print(f"{len(cases) - failures}/{len(cases)} emulated scenarios passed; not hardware evidence")
    return bool(failures)


if __name__ == "__main__":
    raise SystemExit(main())
