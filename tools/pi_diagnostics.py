#!/usr/bin/env python3
"""Receive MantOS diagnostic datagrams, optionally verifying a native ack."""

import argparse
from collections import OrderedDict
from contextlib import ExitStack, redirect_stderr, redirect_stdout
from dataclasses import dataclass
from datetime import datetime, timezone
import errno
import ipaddress
import os
import socket
import struct
import sys
import time


HEADER = struct.Struct("!4sBBHIII")
MAX_DATAGRAM_SIZE = 512
SEQUENCE_MASK = 0xFFFFFFFF
KIND_NAMES = {1: "boot", 2: "log", 3: "heartbeat", 4: "panic"}
TRIAL_EVENTS = (
    (1, "MantOS ARMv6 ethernet-v1"),
    (2, "LAN9514 link up"),
) + ((3, "alive"),) * 4
CHALLENGE_PREFIX = b"MTCH0001"
ACK_PREFIX = b"MTACK001"
ACK_SIZE = 32
PRIVATE_NETWORKS = tuple(ipaddress.IPv4Network(network) for network in (
    "10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16",
))


class PacketError(ValueError):
    """A datagram does not conform to the diagnostic v1 contract."""


class TrialLog:
    """Mirror each complete receiver line even if the Pi never returns."""

    def __init__(self, console, log):
        self.console = console
        self.log = log

    def write(self, text):
        if text and text != "\n":
            self.log.write(f"{datetime.now(timezone.utc).isoformat()} {text.rstrip()}\n")
            self.log.flush()
        return self.console.write(text)

    def flush(self):
        self.console.flush()
        self.log.flush()


@dataclass(frozen=True)
class Event:
    sender: str
    run_id: int
    sequence: int
    elapsed_ms: int
    kind: int
    payload: str

    @property
    def kind_name(self):
        return KIND_NAMES[self.kind]


@dataclass(frozen=True)
class Gap:
    sender: str
    run_id: int
    first: int
    last: int
    count: int


def decode_datagram(data, sender=""):
    """Decode one complete datagram, rejecting truncation and trailing data."""
    if len(data) > MAX_DATAGRAM_SIZE:
        raise PacketError("datagram exceeds 512 bytes")
    if len(data) < HEADER.size:
        raise PacketError("datagram is shorter than the 20-byte header")

    magic, version, kind, payload_length, run_id, sequence, elapsed_ms = (
        HEADER.unpack(data[: HEADER.size])
    )
    if magic != b"MANT":
        raise PacketError("bad magic")
    if version != 1:
        raise PacketError("unsupported version")
    if kind not in KIND_NAMES:
        raise PacketError("unknown event kind")

    payload_bytes = data[HEADER.size :]
    if len(payload_bytes) != payload_length:
        raise PacketError("payload length does not match datagram")
    try:
        payload = payload_bytes.decode("utf-8", "strict")
    except UnicodeDecodeError:
        raise PacketError("payload is not strict UTF-8") from None

    return Event(sender, run_id, sequence, elapsed_ms, kind, payload)


class SequenceTracker:
    """Track forward sequence gaps with bounded sender/run state."""

    def __init__(self, max_streams=128):
        if max_streams < 1:
            raise ValueError("max_streams must be positive")
        self.max_streams = max_streams
        self._expected = OrderedDict()

    @property
    def stream_count(self):
        return len(self._expected)

    def observe(self, sender, run_id, sequence):
        """Return gaps for forward progress; ignore duplicates and old events."""
        key = (sender, run_id)
        if key not in self._expected:
            # The first observed event establishes this stream's baseline.
            self._expected[key] = (sequence + 1) & SEQUENCE_MASK
            self._trim()
            return []

        expected = self._expected[key]
        self._expected.move_to_end(key)
        distance = (sequence - expected) & SEQUENCE_MASK
        if distance >= 0x80000000:
            # A duplicate or an out-of-order packet must not rewind the stream.
            return []

        self._expected[key] = (sequence + 1) & SEQUENCE_MASK
        if distance == 0:
            return []
        return [
            Gap(
                sender=sender,
                run_id=run_id,
                first=expected,
                last=(sequence - 1) & SEQUENCE_MASK,
                count=distance,
            )
        ]

    def _trim(self):
        while len(self._expected) > self.max_streams:
            self._expected.popitem(last=False)


def format_event(event):
    return (
        "event sender={} run_id={} sequence={} elapsed_ms={} kind={} payload={}"
        .format(
            ascii(event.sender),
            event.run_id,
            event.sequence,
            event.elapsed_ms,
            event.kind_name,
            ascii(event.payload),
        )
    )


def format_gap(gap):
    return (
        "gap sender={} run_id={} first={} last={} count={}"
        .format(
            ascii(gap.sender), gap.run_id, gap.first, gap.last, gap.count
        )
    )


def read_event(sock, stderr, source=None):
    # One extra byte distinguishes an oversized datagram from an exact maximum.
    try:
        data, address = sock.recvfrom(MAX_DATAGRAM_SIZE + 1)
    except OSError as exc:
        # Winsock may reject the entire datagram instead of truncating it.
        if getattr(exc, "winerror", None) == 10040 or exc.errno == errno.EMSGSIZE:
            print(
                "malformed error={}".format(ascii("datagram exceeds 512 bytes")),
                file=stderr,
                flush=True,
            )
            return None
        raise
    if source is not None and address != source:
        return None
    sender = address[0]
    try:
        return decode_datagram(data, sender)
    except PacketError as exc:
        print(
            "malformed sender={} error={}".format(ascii(sender), ascii(str(exc))),
            file=stderr,
            flush=True,
        )
        return None


def receive_once(sock, tracker, stdout=None, stderr=None):
    """Receive and report one datagram; return its Event, or None if malformed."""
    if stdout is None:
        stdout = sys.stdout
    event = read_event(sock, sys.stderr if stderr is None else stderr)
    if event is None:
        return None
    for gap in tracker.observe(event.sender, event.run_id, event.sequence):
        print(format_gap(gap), file=stdout, flush=True)
    print(format_event(event), file=stdout, flush=True)
    return event


def verify_trial(sock, source, run_id, timeout, stdout=None, stderr=None):
    """Collect one trial, tolerating UDP reordering without extending the deadline."""
    stdout = sys.stdout if stdout is None else stdout
    stderr = sys.stderr if stderr is None else stderr
    deadline = time.monotonic() + timeout
    received = {}
    while len(received) < len(TRIAL_EVENTS):
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            break
        sock.settimeout(remaining)
        try:
            event = read_event(sock, stderr, source)
        except socket.timeout:
            break
        if event is None or event.run_id != run_id:
            continue
        seq = event.sequence
        if (seq >= len(TRIAL_EVENTS)
                or (event.kind, event.payload) != TRIAL_EVENTS[seq]
                or event.elapsed_ms >= 12000
                or (seq in received and received[seq] != event)):
            raise PacketError(f"unexpected trial event: {format_event(event)}")
        if seq not in received:
            received[seq] = event
            print(format_event(event), file=stdout, flush=True)
    missing = [n for n in range(len(TRIAL_EVENTS)) if n not in received]
    if missing:
        raise PacketError(f"run {run_id} incomplete: missing sequences {missing}")
    events = [received[n] for n in range(len(TRIAL_EVENTS))]
    if any(a.elapsed_ms > b.elapsed_ms for a, b in zip(events, events[1:])):
        raise PacketError(f"run {run_id}: device time went backwards")
    print(f"verified UDP events sender={source[0]}:{source[1]} run_id={run_id} count={len(events)}",
          file=stdout, flush=True)
    return events


def verify_ack(sock, source, run_id, timeout, stdout=None):
    """Send one challenge and require its exact reply from the same UDP peer."""
    stdout = sys.stdout if stdout is None else stdout
    if timeout <= 0:
        raise PacketError(f"run {run_id} ack missing or invalid")
    deadline = time.monotonic() + min(timeout, 2)
    token = os.urandom(20)
    challenge = CHALLENGE_PREFIX + struct.pack("!I", run_id) + token
    expected = ACK_PREFIX + struct.pack("!I", run_id) + token
    sock.sendto(challenge, source)
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise PacketError(f"run {run_id} ack missing or invalid")
        sock.settimeout(remaining)
        try:
            data, address = sock.recvfrom(ACK_SIZE + 1)
        except socket.timeout:
            raise PacketError(f"run {run_id} ack missing or invalid") from None
        except OSError as exc:
            if getattr(exc, "winerror", None) == 10040 or exc.errno == errno.EMSGSIZE:
                raise PacketError(f"run {run_id} ack missing or invalid") from None
            raise
        if address != source:
            continue
        if data == expected:
            print(f"verified UDP ack sender={source[0]}:{source[1]} run_id={run_id}",
                  file=stdout, flush=True)
            return expected


def serve(sock, tracker=None, stdout=None, stderr=None):
    if tracker is None:
        tracker = SequenceTracker()
    while True:
        receive_once(sock, tracker, stdout, stderr)


def port_number(value):
    try:
        port = int(value)
    except ValueError:
        raise argparse.ArgumentTypeError("port must be an integer") from None
    if not 0 <= port <= 65535:
        raise argparse.ArgumentTypeError("port must be between 0 and 65535")
    return port


def build_parser():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--bind",
        default="127.0.0.1",
        help="UDP bind address (default: loopback only)",
    )
    parser.add_argument(
        "--port", type=port_number, default=5000, help="UDP port (default: 5000)"
    )
    parser.add_argument("--expect-sender", type=ipaddress.IPv4Address,
                        help="require one Ethernet trial from this IPv4 address and UDP port 5001")
    parser.add_argument("--expect-run", type=int, help="expected nonzero 32-bit Ethernet run ID")
    parser.add_argument("--require-ack", action="store_true",
                        help="require a native MTACK001 reply within the trial deadline")
    parser.add_argument("--timeout", type=int, help="trial deadline in seconds (1-600, default 120)")
    parser.add_argument("--log", help="also write UTC-stamped output to a new file; never overwrite")
    return parser


def main(argv=None):
    parser = build_parser()
    arguments = list(argv) if argv is not None else sys.argv[1:]
    args = parser.parse_args(arguments)
    verifying = args.expect_sender is not None
    if verifying != (args.expect_run is not None):
        parser.error("use --expect-sender and --expect-run together")
    if verifying and not 0 < args.expect_run <= SEQUENCE_MASK:
        parser.error("--expect-run must be a nonzero 32-bit integer")
    if args.timeout is not None and (not verifying or not 1 <= args.timeout <= 600):
        parser.error("--timeout requires trial verification and must be 1-600 seconds")
    if args.require_ack:
        if not verifying:
            parser.error("--require-ack requires --expect-sender and --expect-run")
        if args.port != 5000:
            parser.error("--require-ack requires --port 5000")
        if not any(arg == "--bind" or arg.startswith("--bind=") for arg in arguments):
            parser.error("--require-ack requires an explicit --bind address")
        try:
            bind = ipaddress.IPv4Address(args.bind)
            sender = args.expect_sender
        except ipaddress.AddressValueError:
            parser.error("--require-ack requires an explicit IPv4 --bind address")
        if bind.is_unspecified or bind.is_multicast or bind.is_reserved or bind == ipaddress.IPv4Address("255.255.255.255"):
            parser.error("--require-ack requires a specific unicast --bind address")
        if bind.is_loopback != sender.is_loopback:
            parser.error("--require-ack requires bind and sender in the same private /24 or loopback")
        if not bind.is_loopback:
            if not any(bind in network and sender in network for network in PRIVATE_NETWORKS):
                parser.error("--require-ack requires sender and bind on the same private /24")
            if ipaddress.IPv4Network(f"{bind}/24", strict=False) != ipaddress.IPv4Network(f"{sender}/24", strict=False):
                parser.error("--require-ack requires sender and bind on the same private /24")
    try:
        with ExitStack() as stack:
            if args.log:
                log = stack.enter_context(open(args.log, "x", encoding="utf-8"))
                stack.enter_context(redirect_stdout(TrialLog(sys.stdout, log)))
                stack.enter_context(redirect_stderr(TrialLog(sys.stderr, log)))
            sock = stack.enter_context(socket.socket(socket.AF_INET, socket.SOCK_DGRAM))
            sock.bind((args.bind, args.port))
            bind_address, bind_port = sock.getsockname()[:2]
            print(
                "listening bind={} port={}".format(
                    ascii(bind_address), bind_port
                ),
                flush=True,
            )
            if verifying:
                print(f"expecting sender={args.expect_sender}:5001 run_id={args.expect_run} "
                      f"timeout={args.timeout or 120}s", flush=True)
                try:
                    timeout = args.timeout or 120
                    started = time.monotonic() if args.require_ack else None
                    verify_trial(sock, (str(args.expect_sender), 5001), args.expect_run, timeout)
                    if args.require_ack:
                        remaining = max(0, min(2, timeout - (time.monotonic() - started)))
                        verify_ack(sock, (str(args.expect_sender), 5001), args.expect_run,
                                   remaining)
                except PacketError as exc:
                    print(f"verification failed: {exc}", file=sys.stderr)
                    return 1
            else:
                serve(sock)
    except KeyboardInterrupt:
        return 130 if verifying else 0
    except OSError as exc:
        print("receiver error={}".format(ascii(str(exc))), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
