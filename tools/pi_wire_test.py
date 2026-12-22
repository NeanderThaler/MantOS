#!/usr/bin/env python3
"""Run one bounded Linux-assisted IPv4 UDP wire test (not bare-metal evidence).

The sender executes only the explicitly supplied, non-setuid local ELF and
sends its six length-prefixed MANT records unchanged.  The receiver returns a
single random challenge and one distinct acknowledgement.  Private addresses
are checked as a /24; loopback pairs are reserved for offline tests.
"""

import argparse
import ipaddress
import math
import os
from pathlib import Path
import socket
import stat
import struct
import subprocess
import sys
import time

import pi_diagnostics as diagnostics


SENDER_PORT = 5001
RECEIVER_PORT = 5000
FIXTURE_TIMES = (0, 1, 301, 601, 901, 1201)
EXPECTED_EVENTS = (
    (1, "boot", "MantOS ARMv6 Linux-assisted wire test", 0),
    (2, "link_up", "Linux eth0 transport", 1),
    (3, "alive", "wire test alive", 301),
    (3, "alive", "wire test alive", 601),
    (3, "alive", "wire test alive", 901),
    (3, "alive", "wire test alive", 1201),
)
RECORD_LENGTH = struct.Struct("!H")
CONTROL_HEADER = struct.Struct("!8sI20s")
CONTROL_SIZE = CONTROL_HEADER.size
CONTROL_TOKEN_SIZE = 20
CHALLENGE_MAGIC = b"MWCH0001"
ACK_MAGIC = b"MWACK001"
PRIVATE_NETWORKS = tuple(
    ipaddress.IPv4Network(network)
    for network in ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16")
)


class WireError(ValueError):
    """The wire fixture or its control exchange is invalid."""


def run_id(value):
    try:
        number = int(value)
    except ValueError:
        raise argparse.ArgumentTypeError("run ID must be an integer") from None
    if not 1 <= number <= 0xFFFFFFFF:
        raise argparse.ArgumentTypeError("run ID must be a nonzero 32-bit integer")
    return number


def timeout(value):
    try:
        seconds = float(value)
    except ValueError:
        raise argparse.ArgumentTypeError("timeout must be a number") from None
    if not math.isfinite(seconds) or seconds <= 0:
        raise argparse.ArgumentTypeError("timeout must be finite and positive")
    return seconds


def validate_endpoints(local, peer):
    """Return normalized addresses after enforcing the test's network scope."""
    try:
        local_ip = ipaddress.IPv4Address(local)
        peer_ip = ipaddress.IPv4Address(peer)
    except ipaddress.AddressValueError as exc:
        raise WireError(f"local and peer must be IPv4 addresses: {exc}") from None

    if local_ip.is_loopback or peer_ip.is_loopback:
        if not (local_ip.is_loopback and peer_ip.is_loopback):
            raise WireError("loopback tests require two loopback addresses")
        return str(local_ip), str(peer_ip)

    if not any(local_ip in network for network in PRIVATE_NETWORKS) or not any(
        peer_ip in network for network in PRIVATE_NETWORKS
    ):
        raise WireError("local and peer must be on private IPv4 networks")
    local_network = ipaddress.IPv4Network(f"{local_ip}/24", strict=False)
    peer_network = ipaddress.IPv4Network(f"{peer_ip}/24", strict=False)
    if local_network != peer_network:
        raise WireError("local and peer must be on the same private /24 subnet")
    return str(local_ip), str(peer_ip)


def _remaining(deadline):
    remaining = deadline - time.monotonic()
    if remaining <= 0:
        raise WireError("timeout expired")
    return remaining


def validate_event(data, run_number, sequence, sender=""):
    """Decode and check one event against its exact fixture position."""
    if not 0 <= sequence < len(EXPECTED_EVENTS):
        raise WireError(f"sequence {sequence} is outside 0..5")
    try:
        event = diagnostics.decode_datagram(data, sender)
    except diagnostics.PacketError as exc:
        raise WireError(f"invalid MANT datagram: {exc}") from None
    kind, label, payload, fixture_ms = EXPECTED_EVENTS[sequence]
    if event.run_id != run_number:
        raise WireError(f"run ID mismatch: got {event.run_id}, expected {run_number}")
    if event.sequence != sequence:
        raise WireError(f"sequence mismatch: got {event.sequence}, expected {sequence}")
    if (event.kind, event.payload, event.elapsed_ms) != (kind, payload, fixture_ms):
        raise WireError(
            f"fixture mismatch at sequence {sequence}: expected kind={kind} "
            f"payload={payload!r} fixture_ms={fixture_ms}"
        )
    return event


def decode_records(data, run_number):
    """Parse exactly six big-endian-u16-framed records without changing bytes."""
    if not isinstance(data, bytes):
        raise WireError("payload subprocess stdout must be bytes")
    records = []
    offset = 0
    while offset < len(data):
        if len(data) - offset < RECORD_LENGTH.size:
            raise WireError("truncated record length")
        length = RECORD_LENGTH.unpack(data[offset : offset + RECORD_LENGTH.size])[0]
        offset += RECORD_LENGTH.size
        if length > diagnostics.MAX_DATAGRAM_SIZE:
            raise WireError("record exceeds the MANT datagram size limit")
        end = offset + length
        if end > len(data):
            raise WireError("truncated record payload")
        records.append(data[offset:end])
        offset = end
    if len(records) != len(EXPECTED_EVENTS):
        raise WireError(f"expected 6 records, got {len(records)}")
    for sequence, record in enumerate(records):
        validate_event(record, run_number, sequence)
    return records


def trusted_elf(value):
    """Resolve an explicit regular, executable, non-setuid ELF path."""
    path = Path(value).absolute()
    try:
        info = path.lstat()
    except OSError as exc:
        raise WireError(f"cannot inspect payload ELF {path}: {exc}") from None
    if not stat.S_ISREG(info.st_mode) or stat.S_ISLNK(info.st_mode):
        raise WireError("payload must be a regular file, not a symlink")
    if info.st_mode & (stat.S_ISUID | stat.S_ISGID):
        raise WireError("payload ELF must not be setuid or setgid")
    if os.name == "posix" and not info.st_mode & 0o111:
        raise WireError("payload ELF is not executable")
    try:
        with path.open("rb") as stream:
            magic = stream.read(4)
    except OSError as exc:
        raise WireError(f"cannot read payload ELF {path}: {exc}") from None
    if magic != b"\x7fELF":
        raise WireError("payload is not a local ELF file")
    return path


def load_records(path, run_number, seconds):
    """Execute the supplied ELF once, with no shell, arguments, or input."""
    executable = trusted_elf(path)
    try:
        completed = subprocess.run(
            [str(executable)],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            timeout=seconds,
            check=False,
        )
    except subprocess.TimeoutExpired:
        raise WireError("payload subprocess timed out") from None
    if completed.returncode != 0:
        raise WireError(f"payload subprocess exited with status {completed.returncode}")
    return decode_records(completed.stdout, run_number)


def _print_event(role, event, sequence, output):
    label = EXPECTED_EVENTS[sequence][1]
    print(
        f"Linux-assisted {role} run={event.run_id} sequence={sequence} "
        f"kind={label} payload={event.payload!r} fixture_ms={event.elapsed_ms}",
        file=output,
        flush=True,
    )


def _receive(sock, deadline, maximum):
    sock.settimeout(_remaining(deadline))
    try:
        return sock.recvfrom(maximum + 1)
    except socket.timeout:
        raise WireError("timeout waiting for UDP datagram") from None


def _send(sock, data):
    if sock.send(data) != len(data):
        raise WireError("short UDP send")


def _pack_control(magic, run_number, token):
    if len(token) != CONTROL_TOKEN_SIZE:
        raise WireError("control token has the wrong size")
    return CONTROL_HEADER.pack(magic, run_number, token)


def _receive_control(sock, deadline, source, magic, run_number):
    data, address = _receive(sock, deadline, CONTROL_SIZE + 1)
    if address != source:
        raise WireError(f"control source mismatch: got {address}, expected {source}")
    if len(data) != CONTROL_SIZE:
        raise WireError(f"control datagram must be exactly {CONTROL_SIZE} bytes")
    actual_magic, actual_run, token = CONTROL_HEADER.unpack(data)
    if actual_magic != magic:
        raise WireError("control magic mismatch")
    if actual_run != run_number:
        raise WireError("control run ID mismatch")
    return token


def run_send(local, peer, run_number, payload, seconds, output=None):
    output = sys.stdout if output is None else output
    deadline = time.monotonic() + seconds
    records = load_records(payload, run_number, _remaining(deadline))
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
        sock.bind((local, SENDER_PORT))
        sock.connect((peer, RECEIVER_PORT))
        print(
            f"Linux-assisted send run={run_number} source={local}:{SENDER_PORT} "
            f"destination={peer}:{RECEIVER_PORT} records=6",
            file=output,
            flush=True,
        )
        previous = 0
        for sequence, record in enumerate(records):
            delay = (FIXTURE_TIMES[sequence] - previous) / 1000.0
            if delay:
                if delay > _remaining(deadline):
                    raise WireError("timeout during fixture pacing")
                time.sleep(delay)
            _send(sock, record)
            event = validate_event(record, run_number, sequence, peer)
            _print_event("send", event, sequence, output)
            previous = FIXTURE_TIMES[sequence]

        token = _receive_control(
            sock, deadline, (peer, RECEIVER_PORT), CHALLENGE_MAGIC, run_number
        )
        print(
            f"Linux-assisted send run={run_number} sequence=challenge magic=valid",
            file=output,
            flush=True,
        )
        _send(sock, _pack_control(ACK_MAGIC, run_number, token))
        print(
            f"Linux-assisted send run={run_number} sequence=acknowledgement sent=1",
            file=output,
            flush=True,
        )
    print(
        f"Linux-assisted two-way result=PASS run={run_number} role=send acknowledged=1",
        file=output,
        flush=True,
    )


def run_receive(local, peer, run_number, seconds, output=None):
    output = sys.stdout if output is None else output
    deadline = time.monotonic() + seconds
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
        sock.bind((local, RECEIVER_PORT))
        sock.connect((peer, SENDER_PORT))
        print(
            f"Linux-assisted receive run={run_number} source={local}:{RECEIVER_PORT} "
            f"destination={peer}:{SENDER_PORT}",
            file=output,
            flush=True,
        )
        received = {}
        while len(received) < len(EXPECTED_EVENTS):
            data, address = _receive(sock, deadline, diagnostics.MAX_DATAGRAM_SIZE)
            if address != (peer, SENDER_PORT):
                raise WireError(f"datagram source mismatch: got {address}")
            try:
                event = diagnostics.decode_datagram(data, address[0])
            except diagnostics.PacketError as exc:
                raise WireError(f"invalid MANT datagram: {exc}") from None
            sequence = event.sequence
            if sequence != len(received):
                raise WireError(
                    f"expected sequence {len(received)}, got {sequence}"
                )
            event = validate_event(data, run_number, sequence, address[0])
            received[sequence] = event
            _print_event("receive", event, sequence, output)

        token = os.urandom(CONTROL_TOKEN_SIZE)
        _send(sock, _pack_control(CHALLENGE_MAGIC, run_number, token))
        print(
            f"Linux-assisted receive run={run_number} sequence=challenge sent=1",
            file=output,
            flush=True,
        )
        acknowledgement = _receive_control(
            sock, deadline, (peer, SENDER_PORT), ACK_MAGIC, run_number
        )
        if acknowledgement != token:
            raise WireError("acknowledgement does not match the challenge")
        print(
            f"Linux-assisted receive run={run_number} sequence=acknowledgement received=1",
            file=output,
            flush=True,
        )
    print(
        f"Linux-assisted two-way result=PASS run={run_number} role=receive acknowledged=1",
        file=output,
        flush=True,
    )


def build_parser():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    commands = parser.add_subparsers(dest="command", required=True)
    for name in ("send", "receive"):
        command = commands.add_parser(name)
        command.add_argument("--local", required=True)
        command.add_argument("--peer", required=True)
        command.add_argument("--run-id", required=True, type=run_id)
        command.add_argument("--timeout", type=timeout, default=60.0)
        if name == "send":
            command.add_argument("--payload", required=True)
    return parser


def main(argv=None):
    args = build_parser().parse_args(argv)
    try:
        local, peer = validate_endpoints(args.local, args.peer)
        if args.command == "send":
            run_send(local, peer, args.run_id, args.payload, args.timeout)
        else:
            run_receive(local, peer, args.run_id, args.timeout)
    except (WireError, OSError) as exc:
        print(
            f"Linux-assisted two-way result=FAIL run={args.run_id} error={exc!r}",
            file=sys.stderr,
            flush=True,
        )
        return 1
    except KeyboardInterrupt:
        print(
            f"Linux-assisted two-way result=FAIL run={args.run_id} error=interrupted",
            file=sys.stderr,
            flush=True,
        )
        return 130
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
