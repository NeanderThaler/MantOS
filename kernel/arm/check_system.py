#!/usr/bin/env python3
"""Run MantOS for the Pi on QEMU's BCM2835 (raspi1ap) and read its display.

A second image has its network on a serial port, where this check answers as a
neighbor and opens the web page.

The kernel keeps a copy of what it sent to the ST7789, and this check reads the
text in it with the same font. QEMU has no such display, so the connection itself
is checked by check_display.py and on the board. Passing is not hardware evidence.
"""

import argparse
import itertools
from pathlib import Path
import re
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import zlib

from check_native_log import PASSED, RETURN, ROOT, Machine, device_tree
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


def build(*options):
    output = subprocess.run([sys.executable, ROOT / "kernel/arm/rust/build.py", "--system", *options],
                            check=True, stdout=subprocess.PIPE, text=True).stdout
    print(output.splitlines()[-1])
    return Path(re.search(r"^Trial image: (.*?) \(", output, re.M)[1])


def read_line(pixels, y):
    """The text of one line. Each character has one color on a plain background."""
    text = ""
    for left in range(8, SIZE - 8, 8):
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

    def __init__(self, directory):
        self.path = directory / "network"
        self.server = socket.socket(socket.AF_UNIX)
        self.server.bind(str(self.path))
        self.server.listen()
        self.ports = itertools.count(50000)
        self.pings = self.pages = 0
        self.received = b""
        self.error = None
        self.stopping = False
        self.thread = threading.Thread(target=self.run, daemon=True)

    def run(self):
        try:
            self.link, _ = self.server.accept()
            self.link.settimeout(30)
            while not self.stopping:
                self.resolve()
                self.ping()
                assert self.request("/") == (200, (ROOT / "www/index.html").read_bytes())
                assert self.request("/missing")[0] == 404
                self.pages += 1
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
            elif frame[:6] == NEIGHBOR_MAC and frame[12:14] == struct.pack(">H", kind):
                return frame[14:]

    def receive_ip(self, protocol):
        while True:
            packet = self.receive(0x800)
            size, = struct.unpack(">H", packet[2:4])
            assert packet[12:20] == PI + NEIGHBOR and checksum(packet[:20]) == 0, packet.hex()
            if packet[9] == protocol:
                return packet[20:size]

    def resolve(self):
        ask = bytes((0, 1, 8, 0, 6, 4, 0, 1)) + NEIGHBOR_MAC + NEIGHBOR + bytes(6) + PI
        self.send(0x806, ask, target=b"\xff" * 6)
        answer = self.receive(0x806)
        assert answer[6:18] == b"\0\2" + PI_MAC + PI, answer.hex()

    def ping(self):
        body = struct.pack(">HH", 7, self.pings & 0xFFFF) + bytes(range(56))
        request = b"\x08\0" + struct.pack(">H", checksum(b"\x08\0\0\0" + body)) + body
        self.send_ip(1, request)
        answer = self.receive_ip(1)
        assert answer[:2] == b"\0\0" and answer[4:] == body and checksum(answer) == 0
        self.pings += 1

    def request(self, path):
        """A web request over a TCP connection of its own."""
        port = next(self.ports)
        sequence, expected = 1000, 0

        def pseudo(source, target, segment):
            return source + target + struct.pack(">HH", 6, len(segment)) + segment

        def send(flags, data=b""):
            segment = struct.pack(">HHIIBBHHH", port, 80, sequence, expected, 0x50, flags,
                                  8192, 0, 0) + data
            value = checksum(pseudo(NEIGHBOR, PI, segment))
            self.send_ip(6, segment[:16] + struct.pack(">H", value) + segment[18:])

        def receive():
            while True:
                segment = self.receive_ip(6)
                assert checksum(pseudo(PI, NEIGHBOR, segment)) == 0, "wrong TCP checksum"
                source, target, number, _, offset, flags = struct.unpack(">HHIIBB", segment[:14])
                if (source, target) == (80, port):
                    assert flags & 4 == 0, f"{path}: the Pi closed the connection"
                    return number, flags, segment[(offset >> 4) * 4:]

        # Ask again, as others do: the web server may not have started yet.
        self.link.settimeout(0.5)
        for _ in range(40):
            send(SYN)
            try:
                number, flags, _ = receive()
                break
            except TimeoutError:
                pass
        else:
            raise AssertionError("nobody listens on port 80")
        self.link.settimeout(30)
        assert flags == SYN | ACK, flags
        sequence, expected = sequence + 1, number + 1 & 0xFFFFFFFF
        send(ACK)
        question = f"GET {path} HTTP/1.1\r\nHost: mantos\r\n\r\n".encode()
        send(PUSH | ACK, question)
        sequence += len(question)
        answer = b""
        while True:
            number, flags, data = receive()
            if number == expected:
                answer += data
                expected += len(data) + (flags & FIN)
            if data or flags & FIN:
                send(ACK)
            if number + len(data) + 1 == expected and flags & FIN:
                break
        send(FIN | ACK)
        head, _, body = answer.partition(b"\r\n\r\n")
        length = int(re.search(rb"Content-Length: (\d+)", head)[1])
        assert length == len(body), f"{path}: {len(body)} of {length} bytes"
        return int(head.split()[1]), body


class System(Machine):
    def __init__(self, qemu, image, tree, directory, neighbor=None):
        extra = ("-serial", f"unix:{neighbor.path}") if neighbor else ()
        super().__init__(qemu, image, tree, None, directory, result="SYSTEM_RESULT", extra=extra)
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
        deadline = time.monotonic() + 480
        while not (result := machine.word(machine.result)):
            assert time.monotonic() < deadline, f"stuck at {clock}"
            assert not neighbor.error, f"{neighbor.error} at {clock}"
            pixels = machine.screen()
            if pixels is None or not any(pixels):
                continue
            lines, programs = read_picture(pixels)
            assert lines["header"].split() == ["ID", "PROGRAM", "STATE", "CPU"], lines
            assert "?" not in lines["title"] + lines["cpu"][-4:] + "".join(programs), programs
            clock = lines["title"].split()[1]
            if seconds(clock) == last:
                continue
            last = seconds(clock)
            if pictures and last // 30 not in {int(path.stem) // 30 for path in pictures.iterdir()}:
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
    print(f"      {neighbor.pings} pings, {neighbor.pages} pages, {complete} pictures")
    assert connected >= complete - 3, f"connected in {connected} of {complete} pictures"
    assert min(neighbor.pages, busy_network) >= 20, (neighbor.pages, busy_network)
    assert last >= 598, f"the last picture is from {clock}"
    assert complete >= 100, f"only {complete} complete pictures"
    for name in ("status", "webserver", "load", "worker", "parent", "hello"):
        assert name in {program for program, _ in seen}, f"{name} was never shown: {seen}"
    assert {("load", "running"), ("worker", "ended")} <= seen, seen
    assert busiest >= 95, f"two full loads showed only {busiest}%"


def check_without_adapter(qemu, image, tree, directory):
    """Everything else works although QEMU has no network chip."""
    machine = System(qemu, image, tree, directory)
    last, programs = 0, set()
    try:
        deadline = time.monotonic() + 120
        while last < 30:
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
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--qemu", default="qemu-system-arm")
    parser.add_argument("--dtb", type=Path, help="device tree captured from the board")
    parser.add_argument("--pictures", type=Path, help="save a picture every 30 seconds here")
    args = parser.parse_args()
    if args.pictures:
        args.pictures.mkdir(parents=True, exist_ok=True)
        for old in args.pictures.glob("*.png"):
            old.unlink()
    tree = args.dtb.read_bytes() if args.dtb else device_tree()
    networked = build("--serial-network")
    image = build()
    symbols = read_symbols(image.with_suffix(".elf"))
    present, spi = symbols["screen_present"], symbols["screen_initialize"]
    fail = struct.pack("<2I", 0xE3A00000, 0xE12FFF1E)  # return 0
    error = struct.pack("<2I", 0xE3A00001, 0xE12FFF1E)  # return 1
    cases = {
        "status shows programs and the network until the time is over":
            lambda path: check_status(args.qemu, networked, tree, path, args.pictures),
        "the system works without a network adapter":
            lambda path: check_without_adapter(args.qemu, image, tree, path),
        "a display that fails to start is reported":
            lambda path: check_failure(args.qemu, patched(image, path, spi, error), tree, path,
                                       SCREEN_STAGE),
        "a display that stops working ends the run":
            lambda path: check_failure(args.qemu, patched(image, path, present, fail), tree, path,
                                       STATUS_STAGE),
    }
    failures = 0
    for name, check in cases.items():
        with tempfile.TemporaryDirectory(prefix="mantos-system-") as directory:
            try:
                check(Path(directory))
                print(f"ok    {name}")
            except Exception as exc:
                failures += 1
                print(f"FAIL  {name}: {type(exc).__name__}: {exc}")
    print(f"{len(cases) - failures}/{len(cases)} emulated scenarios passed; not hardware evidence")
    return bool(failures)


if __name__ == "__main__":
    raise SystemExit(main())
