#!/usr/bin/env python3
"""Offline nslookup end-to-end test using QEMU's socket network backend."""

import argparse
import os
from pathlib import Path
import socket
import struct
import subprocess
import sys
import threading
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "misc"))
from conformance import _prepare_x86_disk


PEER_MAC = bytes.fromhex("020000000002")
PEER_IP = 0x0A000202


def checksum(data):
    if len(data) % 2:
        data += b"\0"
    total = sum(struct.unpack("!%dH" % (len(data) // 2), data))
    total = (total & 0xFFFF) + (total >> 16)
    total = (total & 0xFFFF) + (total >> 16)
    return (~total) & 0xFFFF


def wire_name(name):
    result = bytearray()
    for label in name.split("."):
        result.append(len(label))
        result.extend(label.encode("ascii"))
    result.append(0)
    return bytes(result)


def question_name(query):
    at = 12
    labels = []
    while at < len(query):
        length = query[at]
        at += 1
        if length == 0:
            break
        labels.append(query[at:at + length].decode("ascii").lower())
        at += length
    return ".".join(labels)


def response(query, name, wrong_id=False):
    flags = 0x8180
    answers = b""
    count = 1
    if name in ("ipv6.test", "routed.test"):
        if query[-4:] == struct.pack("!HH", 28, 1):
            address = "fe80::2" if name == "ipv6.test" else "2001:db8:42::80"
            answers = b"\xc0\x0c" + struct.pack("!HHIH", 28, 1, 30, 16) + socket.inet_pton(socket.AF_INET6, address)
        else:
            count = 0
    elif name == "unknown.test":
        flags = 0x8183
        count = 0
    elif name == "noaddress.test":
        count = 0
    elif name == "cname.test":
        target = wire_name("alias.test")
        answers = (b"\xc0\x0c" + struct.pack("!HHIH", 5, 1, 30, len(target)) + target)
        answers += wire_name("alias.test") + struct.pack("!HHIH", 1, 1, 30, 4) + bytes([192, 0, 2, 20])
        count = 2
    elif name != "timeout.test":
        answers = b"\xc0\x0c" + struct.pack("!HHIH", 1, 1, 30, 4) + bytes([192, 0, 2, 10])
    header = bytearray(query[:12])
    header[2:4] = struct.pack("!H", flags)
    header[6:8] = struct.pack("!H", count)
    header[8:10] = b"\0\0"
    header[10:12] = b"\0\0"
    if wrong_id:
        header[0] ^= 1
    return bytes(header) + query[12:12 + len(query) - 12] + answers


def udp_frame(query, source_ip, destination_ip, source_mac, destination_mac, source_port, destination_port, payload):
    udp_length = 8 + len(payload)
    udp = struct.pack("!HHHH", source_port, destination_port, udp_length, 0) + payload
    pseudo = struct.pack("!IIBBH", source_ip, destination_ip, 0, 17, udp_length)
    udp_sum = checksum(pseudo + udp) or 0xFFFF
    udp = struct.pack("!HHHH", source_port, destination_port, udp_length, udp_sum) + payload
    total_length = 20 + len(udp)
    ip = bytearray(struct.pack("!BBHHHBBHII", 0x45, 0, total_length, 1, 0x4000, 64, 17, 0,
                               source_ip, destination_ip))
    ip[10:12] = struct.pack("!H", checksum(bytes(ip)))
    ethernet = destination_mac + source_mac + b"\x08\x00"
    return ethernet + bytes(ip) + udp


class DnsPeer:
    def __init__(self):
        self.listener = socket.socket()
        self.listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.listener.bind(("127.0.0.1", 0))
        self.listener.listen(1)
        self.port = self.listener.getsockname()[1]
        self.stop = threading.Event()
        self.counts = {}
        self.thread = threading.Thread(target=self.run, daemon=True)
        self.error = None

    def start(self):
        self.thread.start()

    def run(self):
        try:
            self.listener.settimeout(30)
            connection, _ = self.listener.accept()
            connection.settimeout(0.2)
            with connection:
                pending = bytearray()
                while not self.stop.is_set():
                    try:
                        pending.extend(connection.recv(65536))
                    except socket.timeout:
                        continue
                    except OSError:
                        break
                    while len(pending) >= 4:
                        length = struct.unpack("!I", pending[:4])[0]
                        if length < 14 or length > 65535:
                            raise RuntimeError(f"invalid socket frame length {length}")
                        if len(pending) < 4 + length:
                            break
                        frame = bytes(pending[4:4 + length])
                        del pending[:4 + length]
                        self.frame(frame, connection)
        except Exception as error:
            self.error = error
        finally:
            self.listener.close()

    def frame(self, frame, connection):
        if len(frame) < 42 or frame[12:14] != b"\x08\x06":
            if len(frame) < 34 or frame[12:14] != b"\x08\x00":
                return
            ihl = (frame[14] & 15) * 4
            if frame[23] != 17 or len(frame) < 14 + ihl + 8:
                return
            source_ip = struct.unpack("!I", frame[26:30])[0]
            destination_ip = struct.unpack("!I", frame[30:34])[0]
            udp_at = 14 + ihl
            source_port, destination_port = struct.unpack("!HH", frame[udp_at:udp_at + 4])
            udp_length = struct.unpack("!H", frame[udp_at + 4:udp_at + 6])[0]
            if destination_port != 53 or udp_length < 20:
                return
            query = frame[udp_at + 8:udp_at + udp_length]
            if len(query) < 17:
                return
            name = question_name(query)
            self.counts[name] = self.counts.get(name, 0) + 1
            if name == "timeout.test" or name == "lostfirst.test" and self.counts[name] == 1:
                return
            source_mac = frame[6:12]
            destination_mac = frame[:6]
            if name == "wrongid.test":
                reply = udp_frame(query, PEER_IP, source_ip, PEER_MAC, source_mac,
                                  53, source_port, response(query, name, True))
                connection.sendall(struct.pack("!I", len(reply)) + reply)
            reply = udp_frame(query, PEER_IP, source_ip, PEER_MAC, source_mac,
                              53, source_port, response(query, name))
            connection.sendall(struct.pack("!I", len(reply)) + reply)
            return
        operation = struct.unpack("!H", frame[20:22])[0]
        if operation != 1:
            return
        target_ip = struct.unpack("!I", frame[38:42])[0]
        sender_ip = struct.unpack("!I", frame[28:32])[0]
        sender_mac = frame[6:12]
        arp = struct.pack("!HHBBH", 1, 0x0800, 6, 4, 2)
        arp += PEER_MAC + struct.pack("!I", target_ip) + sender_mac + struct.pack("!I", sender_ip)
        reply = sender_mac + PEER_MAC + b"\x08\x06" + arp
        connection.sendall(struct.pack("!I", len(reply)) + reply)

    def close(self):
        self.stop.set()
        self.thread.join(2)
        if self.error:
            raise self.error


def wait_serial(path, process, predicate, description, timeout=60):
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
    raise RuntimeError(f"timeout waiting for {description}: {data[-2000:]!r}")


def type_command(process, text):
    keys = {".": "dot", "-": "minus", "/": "shift-7", " ": "spc", "\n": "ret"}
    for character in text:
        key = keys.get(character, character)
        process.stdin.write(f"sendkey {key} 30\n".encode("ascii"))
        process.stdin.flush()
        time.sleep(0.04)


def run_case(process, serial, name, server, expected, timeout=20):
    start = serial.stat().st_size if serial.exists() else 0
    command = f"/bin/nslookup {name}" + (f" {server}" if server else "")
    type_command(process, command + "\n")
    data = wait_serial(serial, process,
                       lambda data: data[start:].count(b"msh> ") >= 1,
                       f"the prompt after {name}", timeout)
    output = data[start:]
    print(f"--- {name} ---")
    print(output.decode("utf-8", "replace"))
    if expected not in output:
        raise RuntimeError(f"{name}: missing {expected!r}")
    if name == "unknown.test" and b"name does not exist" not in output:
        raise RuntimeError("unknown name did not report NXDOMAIN")
    if name == "timeout.test" and b"did not answer" not in output:
        raise RuntimeError("timeout did not report a timeout")
    if server is None and b"Server: 10.0.2.3" not in output:
        raise RuntimeError("the configured DNS server was not used")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--disk", required=True)
    parser.add_argument("--kernel", required=True)
    parser.add_argument("--program", required=True)
    parser.add_argument("--mcopy", required=True)
    parser.add_argument("--qemu", default="qemu-system-x86_64")
    parser.add_argument("--run-dir", default="target/dns-qemu")
    parser.add_argument("--user-network", action="store_true")
    parser.add_argument("--real-name", default="example.com")
    args = parser.parse_args()
    root = Path.cwd()
    run_dir = root / args.run_dir
    run_dir.mkdir(parents=True, exist_ok=True)
    disk = _prepare_x86_disk(args.disk, args.kernel, run_dir, "dns-test",
                             "disk.img", args.mcopy)
    subprocess.run([args.mcopy, "-o", "-i", f"{disk}@@1048576", args.program,
                    "::/bin/nslookup"], check=True)
    peer = None if args.user_network else DnsPeer()
    if peer is not None:
        peer.start()
    serial = run_dir / "serial.log"
    if serial.exists():
        serial.unlink()
    process = subprocess.Popen([
        args.qemu, "-display", "none", "-monitor", "stdio", "-no-shutdown",
        "-serial", f"file:{serial}", "-drive", f"file={disk},format=raw,snapshot=on",
        "-netdev", ("user,id=net0" if args.user_network else
                    f"socket,id=net0,connect=127.0.0.1:{peer.port}"),
        "-device", "e1000,netdev=net0",
    ], stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    try:
        address_message = b"DHCP: lease acquired" if args.user_network else b"DHCP: fallback address"
        wait_serial(serial, process, lambda data: address_message in data,
                    "the network address", 90)
        wait_serial(serial, process, lambda data: b"K> " in data, "the boot shell", 30)
        type_command(process, "msh\n")
        wait_serial(serial, process, lambda data: b"msh> " in data, "the shell", 30)
        time.sleep(1)
        if args.user_network:
            run_case(process, serial, args.real_name, "10.0.2.3", b"Address:", 30)
            run_case(process, serial, args.real_name, None, b"Address:", 30)
            print("REAL DNS QEMU CASES PASSED")
        else:
            run_case(process, serial, "normal.test", "10.0.2.2", b"192.0.2.10")
            run_case(process, serial, "cname.test", "10.0.2.2", b"192.0.2.20")
            run_case(process, serial, "unknown.test", "10.0.2.2", b"name does not exist")
            run_case(process, serial, "wrongid.test", "10.0.2.2", b"192.0.2.10")
            run_case(process, serial, "lostfirst.test", "10.0.2.2", b"192.0.2.10", 25)
            run_case(process, serial, "timeout.test", "10.0.2.2", b"did not answer", 25)
            print("ALL DNS QEMU CASES PASSED")
    finally:
        process.terminate()
        try:
            process.wait(5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()
        if peer is not None:
            print("PEER counts", peer.counts, "error", peer.error, flush=True)
            peer.close()
        error = process.stderr.read().decode("utf-8", "replace")
        if error:
            print(error, file=sys.stderr)


if __name__ == "__main__":
    main()
