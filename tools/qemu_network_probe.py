#!/usr/bin/env python3
"""Run an offline, loopback-only QEMU E1000 MANT diagnostic trial.

The guest is configured only through QEMU's named fw_cfg item
``opt/mantos/qemu-network``.  A QEMU socket netdev connects directly to the
loopback peer in this process; slirp and external networks are not used.
"""

import argparse
from dataclasses import dataclass
import hashlib
import ipaddress
import math
import os
from pathlib import Path
import shlex
import socket
import struct
import subprocess
import sys
import time


FW_CFG_NAME = "opt/mantos/qemu-network"
GUEST_IP = "10.0.2.15"
GUEST_MAC = bytes.fromhex("020000000001")
PEER_IP = "10.0.2.16"
PEER_MAC = bytes.fromhex("020000000002")
GUEST_PORT = 5001
PEER_PORT = 5000
MANT_HEADER = struct.Struct("!4sBBHIII")
MAX_MANT_PACKET = 512
CHALLENGE_MAGIC = b"MTCH0001"
ACK_MAGIC = b"MTACK001"
CONTROL_SIZE = 32
EXPECTED_EVENTS = (
    (1, "MantOS x86-64 QEMU E1000"),
    (2, "E1000 link up"),
    (3, "QEMU network probe alive"),
    (3, "QEMU network probe alive"),
    (3, "QEMU network probe alive"),
    (3, "QEMU network probe alive"),
)
PRIVATE_NETWORKS = tuple(
    ipaddress.IPv4Network(network)
    for network in ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16")
)


class ProbeError(ValueError):
    """The QEMU trial did not produce the required, run-specific exchange."""


@dataclass(frozen=True)
class TrialConfig:
    guest_ip: str
    peer_ip: str
    guest_mac: bytes
    peer_mac: bytes
    run_id: int
    guest_timeout_ms: int

    @property
    def text(self):
        return "MQT1 {} {} {} {}".format(
            self.peer_ip,
            self.peer_mac.hex(":"),
            self.run_id,
            self.guest_timeout_ms,
        )

    @property
    def record(self):
        return self.text.encode("ascii") + b"\0"


@dataclass(frozen=True)
class UdpFrame:
    destination_mac: bytes
    source_mac: bytes
    source_ip: str
    destination_ip: str
    source_port: int
    destination_port: int
    payload: bytes


def new_run_id():
    """Return a fresh, nonzero 32-bit run ID for one invocation."""
    return int.from_bytes(os.urandom(4), "big") or 1


def make_config(peer_ip=PEER_IP, peer_mac=PEER_MAC, guest_mac=GUEST_MAC,
                run_id=None, guest_timeout_ms=10_000):
    """Validate and construct the complete guest/peer configuration."""
    try:
        guest = ipaddress.IPv4Address(GUEST_IP)
        peer = ipaddress.IPv4Address(peer_ip)
    except ipaddress.AddressValueError as exc:
        raise ProbeError(f"invalid IPv4 configuration: {exc}") from None
    if str(guest) != GUEST_IP:
        raise ProbeError(f"the kernel's fixed guest address must be {GUEST_IP}")
    if peer == guest or peer == ipaddress.IPv4Address("10.0.2.2"):
        raise ProbeError("peer must be distinct from the guest and gateway")
    if ipaddress.IPv4Network(f"{guest}/24", strict=False) != ipaddress.IPv4Network(
            f"{peer}/24", strict=False):
        raise ProbeError("peer and guest must be on the same /24 subnet")
    if not any(peer in network for network in PRIVATE_NETWORKS):
        raise ProbeError("peer must use a private IPv4 address")
    if not isinstance(peer_mac, bytes) or len(peer_mac) != 6:
        raise ProbeError("peer MAC must contain exactly six bytes")
    if not isinstance(guest_mac, bytes) or len(guest_mac) != 6:
        raise ProbeError("guest MAC must contain exactly six bytes")
    if peer_mac == guest_mac or peer_mac == b"\0" * 6 or peer_mac == b"\xff" * 6:
        raise ProbeError("peer MAC must be distinct, unicast, and nonzero")
    if peer_mac[0] & 1 or guest_mac[0] & 1:
        raise ProbeError("guest and peer MAC addresses must be unicast")
    if run_id is None:
        run_id = new_run_id()
    if not isinstance(run_id, int) or not 1 <= run_id <= 0xFFFFFFFF:
        raise ProbeError("run ID must be a nonzero 32-bit integer")
    if (not isinstance(guest_timeout_ms, int)
            or not 1_000 <= guest_timeout_ms <= 60_000):
        raise ProbeError("guest timeout must be between 1000 and 60000 ms")
    return TrialConfig(str(guest), str(peer), guest_mac, peer_mac,
                       run_id, guest_timeout_ms)


def parse_mac(value):
    try:
        packed = bytes.fromhex(value.replace(":", ""))
    except ValueError:
        raise argparse.ArgumentTypeError("MAC must contain six hexadecimal bytes") from None
    if len(packed) != 6 or value.count(":") != 5:
        raise argparse.ArgumentTypeError("MAC must use xx:xx:xx:xx:xx:xx notation")
    return packed


def positive_run_id(value):
    try:
        number = int(value, 0)
    except ValueError:
        raise argparse.ArgumentTypeError("run ID must be an integer") from None
    if not 1 <= number <= 0xFFFFFFFF:
        raise argparse.ArgumentTypeError("run ID must be a nonzero 32-bit integer")
    return number


def seconds(value):
    try:
        number = float(value)
    except ValueError:
        raise argparse.ArgumentTypeError("timeout must be a number") from None
    if not math.isfinite(number) or number <= 0:
        raise argparse.ArgumentTypeError("timeout must be finite and positive")
    return number


def internet_checksum(data):
    if len(data) & 1:
        data += b"\0"
    total = sum(value for value, in struct.iter_unpack("!H", data))
    while total >> 16:
        total = (total & 0xFFFF) + (total >> 16)
    return (~total) & 0xFFFF


def make_udp_frame(config, source_mac, source_ip, source_port,
                   destination_mac, destination_ip, destination_port, payload):
    """Build one checksummed Ethernet/IPv4/UDP frame for the loopback peer."""
    udp_length = 8 + len(payload)
    udp = bytearray(struct.pack("!HHHH", source_port, destination_port,
                                udp_length, 0) + payload)
    pseudo = (ipaddress.IPv4Address(source_ip).packed
              + ipaddress.IPv4Address(destination_ip).packed
              + b"\0\x11" + struct.pack("!H", udp_length))
    checksum = internet_checksum(pseudo + bytes(udp)) or 0xFFFF
    udp[6:8] = struct.pack("!H", checksum)
    ip = bytearray(20)
    ip[0] = 0x45
    ip[2:4] = struct.pack("!H", 20 + udp_length)
    ip[4:6] = b"\x40\x00"
    ip[6:8] = b"\x40\x00"
    ip[8] = 64
    ip[9] = 17
    ip[12:16] = ipaddress.IPv4Address(source_ip).packed
    ip[16:20] = ipaddress.IPv4Address(destination_ip).packed
    ip[10:12] = struct.pack("!H", internet_checksum(bytes(ip)))
    return (destination_mac + source_mac + b"\x08\x00" + bytes(ip)
            + bytes(udp))


def make_event_frame(config, sequence, elapsed_ms):
    kind, payload = EXPECTED_EVENTS[sequence]
    mant = MANT_HEADER.pack(b"MANT", 1, kind, len(payload.encode("utf-8")),
                            config.run_id, sequence, elapsed_ms) + payload.encode("utf-8")
    return make_udp_frame(
        config, config.guest_mac, config.guest_ip, GUEST_PORT,
        config.peer_mac, config.peer_ip, PEER_PORT, mant,
    )


def make_control_frame(config, magic, token, run_id=None):
    if len(token) != 20:
        raise ProbeError("control token must contain exactly 20 bytes")
    if run_id is None:
        run_id = config.run_id
    payload = magic + struct.pack("!I", run_id) + token
    return make_udp_frame(
        config, config.peer_mac, config.peer_ip, PEER_PORT,
        config.guest_mac, config.guest_ip, GUEST_PORT, payload,
    )


def make_ack_frame(config, token, run_id=None):
    """Build the guest's exact run- and token-bound response to a challenge."""
    if len(token) != 20:
        raise ProbeError("control token must contain exactly 20 bytes")
    if run_id is None:
        run_id = config.run_id
    payload = ACK_MAGIC + struct.pack("!I", run_id) + token
    return make_udp_frame(
        config, config.guest_mac, config.guest_ip, GUEST_PORT,
        config.peer_mac, config.peer_ip, PEER_PORT, payload,
    )


def parse_udp_frame(frame):
    """Parse and authenticate one Ethernet/IPv4/UDP frame, or return None."""
    if len(frame) < 14 + 20 + 8 or frame[12:14] != b"\x08\x00":
        return None
    ip_start = 14
    header_length = (frame[ip_start] & 0x0F) * 4
    if frame[ip_start] >> 4 != 4 or header_length < 20:
        return None
    if ip_start + header_length + 8 > len(frame):
        return None
    total_length = struct.unpack_from("!H", frame, ip_start + 2)[0]
    if total_length < header_length + 8 or ip_start + total_length > len(frame):
        return None
    if (frame[ip_start + 9] != 17 or frame[ip_start + 8] == 0
            or struct.unpack_from("!H", frame, ip_start + 6)[0] & 0xBFFF):
        return None
    if internet_checksum(frame[ip_start:ip_start + header_length]) != 0:
        return None
    source_ip = str(ipaddress.IPv4Address(frame[ip_start + 12:ip_start + 16]))
    destination_ip = str(ipaddress.IPv4Address(frame[ip_start + 16:ip_start + 20]))
    udp_start = ip_start + header_length
    udp_end = ip_start + total_length
    source_port, destination_port, udp_length, checksum = struct.unpack_from(
        "!HHHH", frame, udp_start)
    if udp_length != total_length - header_length or udp_length < 8:
        return None
    segment = frame[udp_start:udp_end]
    if checksum == 0:
        return None
    pseudo = (frame[ip_start + 12:ip_start + 20] + b"\0\x11"
              + struct.pack("!H", udp_length))
    if internet_checksum(pseudo + segment) != 0:
        return None
    return UdpFrame(
        frame[:6], frame[6:12], source_ip, destination_ip,
        source_port, destination_port, segment[8:],
    )


def decode_mant(data):
    if len(data) > MAX_MANT_PACKET or len(data) < MANT_HEADER.size:
        raise ProbeError("invalid MANT datagram length")
    magic, version, kind, payload_length, run_id, sequence, elapsed_ms = (
        MANT_HEADER.unpack(data[:MANT_HEADER.size]))
    if magic != b"MANT" or version != 1 or kind not in (1, 2, 3, 4):
        raise ProbeError("invalid MANT header")
    if len(data) != MANT_HEADER.size + payload_length:
        raise ProbeError("MANT payload length mismatch")
    try:
        payload = data[MANT_HEADER.size:].decode("utf-8", "strict")
    except UnicodeDecodeError:
        raise ProbeError("MANT payload is not strict UTF-8") from None
    return run_id, sequence, elapsed_ms, kind, payload


def is_trial_frame(frame):
    """Identify trial traffic even when an endpoint or run ID is wrong."""
    if len(frame) >= 46 and frame[12:14] == b"\x08\x00":
        if frame[42:46] in (b"MANT", b"MTCH", b"MTAC"):
            return True
    parsed = parse_udp_frame(frame)
    if parsed is None:
        return False
    return {parsed.source_port, parsed.destination_port} == {GUEST_PORT, PEER_PORT}


def _remaining(deadline):
    remaining = deadline - time.monotonic()
    if remaining <= 0:
        raise ProbeError("trial timeout expired")
    return remaining


def _recv_exact(sock, length, deadline):
    data = bytearray()
    while len(data) < length:
        sock.settimeout(_remaining(deadline))
        try:
            chunk = sock.recv(length - len(data))
        except socket.timeout:
            raise ProbeError("timeout waiting for QEMU Ethernet traffic") from None
        if not chunk:
            raise ProbeError("QEMU socket closed during the trial")
        data.extend(chunk)
    return bytes(data)


def read_frame(sock, deadline):
    """Read one QEMU socket-netdev frame with a four-byte big-endian length."""
    length = struct.unpack("!I", _recv_exact(sock, 4, deadline))[0]
    if length < 14 or length > 1518:
        raise ProbeError(f"invalid QEMU Ethernet frame length {length}")
    return _recv_exact(sock, length, deadline)


def send_frame(sock, frame, deadline):
    sock.settimeout(_remaining(deadline))
    try:
        sock.sendall(struct.pack("!I", len(frame)) + frame)
    except (OSError, socket.timeout) as exc:
        raise ProbeError(f"could not send QEMU peer frame: {exc}") from None


def _matches_endpoints(info, config, from_guest):
    if from_guest:
        return (info.destination_mac == config.peer_mac
                and info.source_mac == config.guest_mac
                and info.source_ip == config.guest_ip
                and info.destination_ip == config.peer_ip
                and info.source_port == GUEST_PORT
                and info.destination_port == PEER_PORT)
    return (info.destination_mac == config.guest_mac
            and info.source_mac == config.peer_mac
            and info.source_ip == config.peer_ip
            and info.destination_ip == config.guest_ip
            and info.source_port == PEER_PORT
            and info.destination_port == GUEST_PORT)


def _event_from_frame(frame, config):
    if not is_trial_frame(frame):
        return None
    info = parse_udp_frame(frame)
    if info is None or not info.payload.startswith(b"MANT"):
        raise ProbeError("malformed or unexpected trial UDP frame")
    if not _matches_endpoints(info, config, True):
        raise ProbeError("MANT event has the wrong Ethernet/IP/UDP peer")
    event = decode_mant(info.payload)
    run_id, sequence, elapsed_ms, kind, payload = event
    if run_id != config.run_id:
        raise ProbeError(
            f"stale MANT run ID {run_id}; expected {config.run_id}")
    if sequence >= len(EXPECTED_EVENTS):
        raise ProbeError(f"MANT sequence {sequence} is outside 0..5")
    expected_kind, expected_payload = EXPECTED_EVENTS[sequence]
    if (kind, payload) != (expected_kind, expected_payload):
        raise ProbeError(f"MANT event mismatch at sequence {sequence}")
    if elapsed_ms >= config.guest_timeout_ms:
        raise ProbeError(f"MANT event {sequence} exceeds the guest deadline")
    return event


def _ack_from_frame(frame, config, token):
    if not is_trial_frame(frame):
        return False
    info = parse_udp_frame(frame)
    if info is None or not info.payload.startswith(ACK_MAGIC):
        raise ProbeError("unexpected UDP traffic while awaiting the ACK")
    if not _matches_endpoints(info, config, True):
        raise ProbeError("ACK has the wrong Ethernet/IP/UDP peer")
    expected = ACK_MAGIC + struct.pack("!I", config.run_id) + token
    if info.payload != expected:
        raise ProbeError("ACK run ID or challenge token mismatch")
    return True


def verify_trial(sock, config, timeout=20, output=None, evidence=None):
    """Capture sequences 0..5 and require one exact peer ACK before deadline."""
    output = sys.stdout if output is None else output
    deadline = time.monotonic() + timeout
    received = {}
    frames = {}
    print(f"expecting run={config.run_id} guest={config.guest_ip}:{GUEST_PORT} "
          f"peer={config.peer_ip}:{PEER_PORT}", file=output, flush=True)
    while len(received) < len(EXPECTED_EVENTS):
        frame = read_frame(sock, deadline)
        event = _event_from_frame(frame, config)
        if event is None:
            continue
        run_id, sequence, elapsed_ms, kind, payload = event
        previous = received.get(sequence)
        if previous is not None and previous != event:
            raise ProbeError(f"conflicting duplicate MANT sequence {sequence}")
        received[sequence] = event
        frames[sequence] = frame
        print(f"event run={run_id} sequence={sequence} kind={kind} "
              f"elapsed_ms={elapsed_ms} payload={payload!r}",
              file=output, flush=True)
    ordered = [received[sequence] for sequence in range(len(EXPECTED_EVENTS))]
    if any(left[2] > right[2] for left, right in zip(ordered, ordered[1:])):
        raise ProbeError("guest elapsed time went backwards")

    token = os.urandom(20)
    challenge = make_control_frame(config, CHALLENGE_MAGIC, token)
    send_frame(sock, challenge, deadline)
    print(f"challenge run={config.run_id} token={token.hex()}",
          file=output, flush=True)
    while True:
        frame = read_frame(sock, deadline)
        if _ack_from_frame(frame, config, token):
            print(f"verified run={config.run_id} sequences=0,1,2,3,4,5 "
                  "ack=exact-peer-token", file=output, flush=True)
            if evidence is not None:
                evidence.update({
                    "status": "pass",
                    "run_id": config.run_id,
                    "event_count": len(received),
                    "event_sha256": [hashlib.sha256(frames[sequence]).hexdigest()
                                     for sequence in range(len(received))],
                    "event_frames_hex": [frames[sequence].hex()
                                         for sequence in range(len(received))],
                    "challenge_sha256": hashlib.sha256(challenge).hexdigest(),
                    "challenge_frame_hex": challenge.hex(),
                    "ack_sha256": hashlib.sha256(frame).hexdigest(),
                    "ack_frame_hex": frame.hex(),
                    "peer_ip": config.peer_ip,
                    "peer_mac": config.peer_mac.hex(":"),
                    "guest_ip": config.guest_ip,
                    "guest_mac": config.guest_mac.hex(":"),
                    "token_sha256": hashlib.sha256(token).hexdigest(),
                    "ack": "exact-peer-token",
                })
            return [received[sequence] for sequence in range(6)]


def qemu_arguments(disk, port, config):
    """Build the explicit offline QEMU command; no slirp netdev is used."""
    return [
        "-display", "none",
        "-monitor", "none",
        "-serial", "stdio",
        "-no-reboot",
        "-drive", f"file={disk},format=raw,if=ide,snapshot=on",
        "-netdev", f"socket,id=net0,connect=127.0.0.1:{port}",
        "-device", f"e1000,netdev=net0,mac={config.guest_mac.hex(':')}",
        "-fw_cfg", f"name={FW_CFG_NAME},string={config.text}",
    ]


def _qemu_output(process):
    try:
        stdout, stderr = process.communicate(timeout=2)
    except subprocess.TimeoutExpired:
        process.kill()
        stdout, stderr = process.communicate()
    return (stdout or b"").decode(errors="replace"), (stderr or b"").decode(errors="replace")


def run_qemu(qemu, disk, config, timeout, output=None, error=None, evidence=None):
    """Launch QEMU, connect its loopback netdev, and verify one bounded trial."""
    output = sys.stdout if output is None else output
    error = sys.stderr if error is None else error
    if evidence is not None:
        evidence.update({
            "status": "fail", "run_id": config.run_id,
            "guest_ip": config.guest_ip, "peer_ip": config.peer_ip,
            "guest_mac": config.guest_mac.hex(":"),
            "peer_mac": config.peer_mac.hex(":"),
        })
    disk = Path(disk).resolve()
    if not disk.is_file():
        raise ProbeError(f"QEMU disk is not a regular file: {disk}")
    listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    process = None
    try:
        listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        listener.bind(("127.0.0.1", 0))
        listener.listen(1)
        listener.settimeout(min(5, timeout))
        port = listener.getsockname()[1]
        arguments = [qemu] + qemu_arguments(disk, port, config)
        if evidence is not None:
            evidence["command"] = arguments
            evidence["loopback_port"] = port
        print("qemu " + shlex.join(arguments), file=output, flush=True)
        process = subprocess.Popen(
            arguments, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        try:
            connection, _ = listener.accept()
        except socket.timeout:
            raise ProbeError("timeout waiting for QEMU loopback connection") from None
        with connection:
            connection.settimeout(timeout)
            verify_trial(connection, config, timeout, output, evidence)
        return 0
    except ProbeError as exc:
        if evidence is not None and "error" not in evidence:
            evidence["error"] = str(exc)
        raise
    except (OSError, subprocess.SubprocessError) as exc:
        if evidence is not None and "error" not in evidence:
            evidence["error"] = f"QEMU probe failed: {exc}"
        raise ProbeError(f"QEMU probe failed: {exc}") from None
    finally:
        listener.close()
        if process is not None and process.poll() is None:
            process.terminate()
        if process is not None:
            stdout, stderr = _qemu_output(process)
            if stdout:
                print("qemu stdout:\n" + stdout, file=error, flush=True)
            if stderr:
                print("qemu stderr:\n" + stderr, file=error, flush=True)


def build_parser():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--qemu", default="qemu-system-x86_64",
                        help="QEMU system emulator executable")
    parser.add_argument("--disk", required=True,
                        help="regular MantOS disk image; QEMU snapshot mode prevents writes")
    parser.add_argument("--peer-ip", default=PEER_IP,
                        help=f"explicit guest peer IPv4 address (default {PEER_IP})")
    parser.add_argument("--peer-mac", type=parse_mac, default=PEER_MAC,
                        help="explicit peer MAC (default 02:00:00:00:00:02)")
    parser.add_argument("--guest-mac", type=parse_mac, default=GUEST_MAC,
                        help="explicit E1000 MAC (default 02:00:00:00:00:01)")
    parser.add_argument("--run-id", type=positive_run_id,
                        help="override the fresh random nonzero run ID")
    parser.add_argument("--guest-timeout", type=seconds, default=10,
                        help="guest trial deadline in seconds (1-60, default 10)")
    parser.add_argument("--timeout", type=seconds, default=20,
                        help="overall host deadline in seconds (default 20)")
    return parser


def main(argv=None):
    parser = build_parser()
    args = parser.parse_args(argv)
    if not 1 <= args.guest_timeout <= 60:
        parser.error("--guest-timeout must be between 1 and 60 seconds")
    try:
        config = make_config(
            peer_ip=args.peer_ip, peer_mac=args.peer_mac,
            guest_mac=args.guest_mac, run_id=args.run_id,
            guest_timeout_ms=int(args.guest_timeout * 1000),
        )
        return run_qemu(args.qemu, args.disk, config, args.timeout)
    except ProbeError as exc:
        print(f"verification failed: {exc}", file=sys.stderr, flush=True)
        return 1
    except KeyboardInterrupt:
        return 130


if __name__ == "__main__":
    raise SystemExit(main())
