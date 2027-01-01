#!/usr/bin/env python3
"""Exercise SYS_NET_ADAPTER without a wired QEMU NIC.

The test module attaches its real network adapter and carries Ethernet records
over QEMU's USB serial adapter. This process is the deterministic DHCP, ARP and
ICMP peer. No external network or physical device is used.
"""

import argparse
from pathlib import Path
import socket
import struct
import subprocess
import sys
import threading
import time
import traceback

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "misc"))
from conformance import _prepare_x86_disk, _stop_process
from ping_qemu_test import type_ping_command


GUEST_MAC = bytes.fromhex("020000000001")
PEER_MAC = bytes.fromhex("020000000002")
BROADCAST_MAC = b"\xff" * 6
GUEST_IP = "10.0.2.15"
PEER_IP = "10.0.2.16"
SERVER_IP = "10.0.2.2"
BROADCAST_IP = "255.255.255.255"
COOKIE = b"\x63\x82\x53\x63"


def address(text):
    return socket.inet_aton(text)


def checksum(data):
    if len(data) & 1:
        data += b"\0"
    total = sum(value for value, in struct.iter_unpack("!H", data))
    while total >> 16:
        total = (total & 0xFFFF) + (total >> 16)
    return (~total) & 0xFFFF


def ipv4_frame(source_mac, destination_mac, source_ip, destination_ip,
               protocol, payload):
    header = bytearray(struct.pack(
        "!BBHHHBBHII", 0x45, 0, 20 + len(payload), 1, 0x4000,
        64, protocol, 0, int.from_bytes(address(source_ip), "big"),
        int.from_bytes(address(destination_ip), "big")))
    header[10:12] = struct.pack("!H", checksum(bytes(header)))
    return destination_mac + source_mac + b"\x08\x00" + bytes(header) + payload


def udp_frame(source_mac, destination_mac, source_ip, destination_ip,
              source_port, destination_port, payload):
    udp_length = 8 + len(payload)
    udp = bytearray(struct.pack("!HHHH", source_port, destination_port,
                                udp_length, 0) + payload)
    pseudo = (address(source_ip) + address(destination_ip) + b"\0\x11"
              + struct.pack("!H", udp_length))
    udp[6:8] = struct.pack("!H", checksum(pseudo + bytes(udp)) or 0xFFFF)
    return ipv4_frame(source_mac, destination_mac, source_ip, destination_ip,
                      17, bytes(udp))


def parse_udp(frame):
    if len(frame) < 42 or frame[12:14] != b"\x08\x00":
        return None
    header_length = (frame[14] & 15) * 4
    if frame[14] >> 4 != 4 or header_length < 20 or frame[23] != 17:
        return None
    total_length = struct.unpack_from("!H", frame, 16)[0]
    if total_length < header_length + 8 or 14 + total_length > len(frame):
        return None
    udp_at = 14 + header_length
    source_port, destination_port, udp_length, received_sum = struct.unpack_from(
        "!HHHH", frame, udp_at)
    if udp_length != total_length - header_length or udp_length < 8:
        return None
    segment = frame[udp_at:udp_at + udp_length]
    pseudo = frame[26:34] + b"\0\x11" + struct.pack("!H", udp_length)
    if received_sum and checksum(pseudo + segment) != 0:
        return None
    return (frame[26:30], frame[30:34], source_port, destination_port,
            segment[8:])


def dhcp_kind(packet):
    if len(packet) < 241 or packet[236:240] != COOKIE:
        return None
    offset = 240
    while offset < len(packet):
        code = packet[offset]
        offset += 1
        if code == 0:
            continue
        if code == 255:
            break
        if offset >= len(packet):
            return None
        length = packet[offset]
        offset += 1
        if offset + length > len(packet):
            return None
        if code == 53 and length == 1:
            return packet[offset]
        offset += length
    return None


def option(packet, code, value):
    packet.extend((code, len(value)))
    packet.extend(value)


def dhcp_reply(request, kind):
    if len(request) < 240:
        raise ValueError("short DHCP request")
    packet = bytearray(240)
    packet[0:3] = b"\x02\x01\x06"
    packet[4:8] = request[4:8]
    packet[16:20] = address(GUEST_IP)
    packet[28:44] = request[28:44]
    packet[236:240] = COOKIE
    options = bytearray()
    option(options, 53, bytes((kind,)))
    option(options, 54, address(SERVER_IP))
    option(options, 50, address(GUEST_IP))
    option(options, 1, address("255.255.255.0"))
    option(options, 3, address(SERVER_IP))
    option(options, 51, struct.pack("!I", 300))
    option(options, 58, struct.pack("!I", 150))
    option(options, 59, struct.pack("!I", 260))
    options.append(255)
    packet.extend(options)
    return udp_frame(PEER_MAC, BROADCAST_MAC, SERVER_IP, BROADCAST_IP,
                     67, 68, bytes(packet))


def arp_reply(frame):
    if len(frame) < 42 or frame[20:22] != b"\0\x01":
        return None
    if frame[38:42] != address(PEER_IP):
        return None
    sender_mac = frame[22:28]
    sender_ip = frame[28:32]
    arp = struct.pack("!HHBBH", 1, 0x0800, 6, 4, 2)
    arp += PEER_MAC + address(PEER_IP) + sender_mac + sender_ip
    return sender_mac + PEER_MAC + b"\x08\x06" + arp


def icmp_reply(frame):
    header_length = (frame[14] & 15) * 4
    total_length = struct.unpack_from("!H", frame, 16)[0]
    start = 14 + header_length
    end = 14 + total_length
    if frame[23] != 1 or start + 8 > end or frame[start] != 8:
        return None
    message = bytearray(frame[start:end])
    message[0] = 0
    message[2:4] = b"\0\0"
    message[2:4] = struct.pack("!H", checksum(bytes(message)))
    return ipv4_frame(PEER_MAC, frame[6:12], PEER_IP,
                      socket.inet_ntoa(frame[26:30]), 1, bytes(message))


class Peer:
    def __init__(self, connection):
        self.connection = connection
        self.connection.settimeout(0.2)
        self.stop = threading.Event()
        self.error = None
        self.traceback = None
        self.pending = bytearray()
        self.thread = threading.Thread(target=self.run, daemon=True)
        self.discoveries = 0
        self.requests = 0
        self.icmp_requests = 0
        self.frames = 0

    def start(self):
        self.thread.start()

    def send(self, frame):
        if len(frame) >= 34 and frame[12:14] == b"\x08\x00" and frame[23] == 17:
            if parse_udp(frame) is None:
                raise ValueError("fixture generated an invalid UDP frame")
        self.connection.sendall(struct.pack("<H", len(frame)) + frame)

    def frame(self, frame):
        self.frames += 1
        if frame[6:12] != GUEST_MAC:
            raise ValueError("frame from an unexpected source MAC")
        if frame[12:14] == b"\x08\x06":
            reply = arp_reply(frame)
            if reply is not None:
                self.send(reply)
            return
        if frame[12:14] != b"\x08\x00" or len(frame) < 34:
            return
        if frame[23] == 17:
            parsed = parse_udp(frame)
            if parsed is None:
                raise ValueError("invalid UDP frame from guest")
            _source_ip, _destination_ip, source_port, destination_port, payload = parsed
            if (source_port, destination_port) != (68, 67):
                return
            kind = dhcp_kind(payload)
            if kind == 1:
                self.discoveries += 1
                self.send(dhcp_reply(payload, 2))
            elif kind == 3:
                self.requests += 1
                self.send(dhcp_reply(payload, 5))
            return
        if frame[23] == 1:
            reply = icmp_reply(frame)
            if reply is not None:
                self.icmp_requests += 1
                self.send(reply)

    def run(self):
        try:
            while not self.stop.is_set():
                try:
                    data = self.connection.recv(65536)
                except socket.timeout:
                    continue
                if not data:
                    return
                self.pending.extend(data)
                while len(self.pending) >= 2:
                    length = struct.unpack_from("<H", self.pending)[0]
                    if not 14 <= length <= 1514:
                        raise ValueError(f"invalid Ethernet record length {length}")
                    record = 2 + length
                    if len(self.pending) < record:
                        break
                    frame = bytes(self.pending[2:record])
                    del self.pending[:record]
                    self.frame(frame)
        except Exception as error:
            if not self.stop.is_set():
                self.error = error
                self.traceback = traceback.format_exc()
        finally:
            self.connection.close()

    def close(self):
        self.stop.set()
        self.thread.join(2)
        if self.error:
            raise self.error


def wait_serial(path, process, predicate, description, timeout):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if path.exists():
            data = path.read_bytes()
            if predicate(data):
                return data
        if process.poll() is not None:
            raise RuntimeError(f"QEMU exited before {description}: {process.returncode}")
        time.sleep(0.1)
    data = path.read_bytes() if path.exists() else b""
    raise RuntimeError(f"timeout waiting for {description}: {data[-3000:]!r}")


def mcopy(disk, source, destination, executable):
    subprocess.run([executable, "-o", "-i", f"{disk}@@1048576",
                    str(source), destination], check=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--disk", required=True)
    parser.add_argument("--kernel", required=True)
    parser.add_argument("--program", required=True)
    parser.add_argument("--fallback-program")
    parser.add_argument("--ping-program", required=True)
    parser.add_argument("--mcopy", required=True)
    parser.add_argument("--mmd", default="mmd")
    parser.add_argument("--mdir", default="mdir")
    parser.add_argument("--qemu", default="qemu-system-x86_64")
    parser.add_argument("--run-dir", default="target/adapter-qemu")
    parser.add_argument("--timeout", type=float, default=120)
    args = parser.parse_args()

    run_dir = Path.cwd() / args.run_dir
    run_dir.mkdir(parents=True, exist_ok=True)
    disk = _prepare_x86_disk(args.disk, args.kernel, run_dir, "adapter-test",
                             "disk.img", args.mcopy)
    fallback = args.fallback_program or args.program
    for destination in ("::/MantOS/kernel/current", "::/MantOS/kernel/fallback",
                        "::/MantOS/conf", "::/bin"):
        probe = subprocess.run([args.mdir, "-i", f"{disk}@@1048576", destination],
                               stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                               stderr=subprocess.DEVNULL, timeout=10)
        if probe.returncode != 0:
            subprocess.run([args.mmd, "-i", f"{disk}@@1048576", destination],
                           stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                           stderr=subprocess.DEVNULL, timeout=10, check=True)
    for folder, program in (("current", args.program),
                            ("fallback", fallback)):
        mcopy(disk, program, f"::/MantOS/kernel/{folder}/adapter", args.mcopy)
    mcopy(disk, args.ping_program, "::/bin/ping", args.mcopy)
    for name, text in (("modules.yml", "modules:\n  - adapter\n"),
                       ("devices.yml", "adapter: usb 0403:6001\n")):
        source = run_dir / name
        source.write_text(text, encoding="utf-8")
        mcopy(disk, source, f"::/MantOS/conf/{name}", args.mcopy)

    serial = run_dir / "serial.log"
    if serial.exists():
        serial.unlink()
    server = socket.socket()
    server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    server.bind(("127.0.0.1", 0))
    server.listen(1)
    server.settimeout(args.timeout)
    command = [
        args.qemu, "-machine", "pc", "-display", "none", "-monitor", "stdio",
        "-no-shutdown", "-serial", f"file:{serial}",
        "-drive", f"file={disk},format=raw,snapshot=on", "-nic", "none",
        "-device", "qemu-xhci,id=xhci",
        "-chardev", f"socket,id=line,host=127.0.0.1,port={server.getsockname()[1]}",
        "-device", "usb-serial,id=adapter,bus=xhci.0,chardev=line",
    ]
    process = subprocess.Popen(command, stdin=subprocess.PIPE,
                               stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    peer = None
    try:
        connection, _ = server.accept()
        peer = Peer(connection)
        peer.start()
        wait_serial(serial, process,
                    lambda data: b"adapter: attached" in data
                    and b"adapter: link up" in data,
                    "SYS_NET_ADAPTER attach and link", args.timeout)
        data = wait_serial(serial, process,
                           lambda data: b"DHCP: lease acquired" in data,
                           "the DHCP lease", args.timeout)
        if b"net: adapter " in data or b"DHCP: fallback address" in data:
            raise RuntimeError("the test used a wired adapter or fallback address")
        wait_serial(serial, process, lambda data: b"K> " in data,
                    "the boot shell", 30)
        type_ping_command(process, "msh\n")
        wait_serial(serial, process, lambda data: b"msh> " in data,
                    "the module shell", 30)
        start = serial.stat().st_size
        type_ping_command(process, "/bin/ping -c 1 10.0.2.16\n")
        data = wait_serial(serial, process,
                           lambda data: data[start:].count(b"msh> ") >= 1,
                           "the ping summary", 45)[start:]
        print(data.decode("utf-8", "replace"))
        if b"Reply from 10.0.2.16: number 1" not in data:
            raise RuntimeError("missing ICMP echo reply")
        if b"Summary: 1 sent, 1 received, 0% lost" not in data:
            raise RuntimeError("missing successful ICMP summary")
        if peer.error:
            raise peer.error
        if peer.discoveries < 1 or peer.requests < 1 or peer.icmp_requests < 1:
            raise RuntimeError(f"missing fixture traffic: {peer.discoveries=} "
                               f"{peer.requests=} {peer.icmp_requests=}")
        print(f"ADAPTER QEMU CASE PASSED: DHCP discover/request, ICMP round trip; "
              f"{peer.frames} Ethernet frames; no wired NIC")
    except Exception:
        if serial.exists():
            print(serial.read_text(errors="replace")[-8000:])
        if peer is not None:
            print(f"peer stats: frames={peer.frames} discoveries={peer.discoveries} "
                  f"requests={peer.requests} icmp={peer.icmp_requests}", file=sys.stderr)
        if peer is not None and peer.error:
            print(f"fixture error: {peer.error}", file=sys.stderr)
            if peer.traceback:
                print(peer.traceback, file=sys.stderr)
        raise
    finally:
        if peer is not None:
            peer.stop.set()
            peer.thread.join(2)
        _stop_process(process)
        if process.stdin:
            process.stdin.close()
        server.close()
        error = process.stderr.read().decode("utf-8", "replace")
        if error:
            print(error, file=sys.stderr)


if __name__ == "__main__":
    main()
