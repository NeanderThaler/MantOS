#!/usr/bin/env python3
"""Receive MantOS diagnostic datagrams, optionally verifying a native ack."""

import argparse
from collections import OrderedDict
from contextlib import ExitStack, redirect_stderr, redirect_stdout
from dataclasses import dataclass
from datetime import datetime, timezone
import errno
import ipaddress
import json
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


class OutputPathError(ValueError):
    """A JSON Lines output path is invalid."""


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


class JsonlExporter:
    """Write one UTC-stamped JSON record at a time, without buffering events."""

    def __init__(self, stream, stderr=None):
        self.stream = stream
        self.stderr = stderr
        self.failed = False

    @classmethod
    def open(cls, path, stderr=None):
        try:
            raw_path = os.fspath(path)
        except (OSError, TypeError, ValueError) as exc:
            raise OutputPathError(
                f"invalid JSONL output path {path!r}: {exc}"
            ) from exc
        if not raw_path:
            raise OutputPathError("JSONL output path must not be empty")
        try:
            stream = open(raw_path, "x", encoding="utf-8", newline="\n")
        except FileExistsError:
            raise
        except (OSError, TypeError, ValueError) as exc:
            raise OutputPathError(
                f"invalid JSONL output path {raw_path!r}: {exc}"
            ) from exc
        return cls(stream, stderr)

    def __enter__(self):
        return self

    def __exit__(self, exc_type, exc_value, traceback):
        self.close()

    def _fail(self, exc):
        self.failed = True
        stderr = self.stderr if self.stderr is not None else sys.stderr
        try:
            print(f"jsonl error={ascii(str(exc))}", file=stderr, flush=True)
        except Exception:
            pass

    def close(self):
        stream, self.stream = self.stream, None
        if stream is None:
            return
        try:
            stream.close()
        except Exception as exc:
            self._fail(exc)

    def write(self, record):
        if self.failed or self.stream is None:
            return False
        try:
            line = json.dumps(
                record, ensure_ascii=True, allow_nan=False, separators=(",", ":")
            )
            text = line + "\n"
            written = self.stream.write(text)
            if written != len(text):
                raise OSError("short JSONL write")
            self.stream.flush()
        except Exception as exc:
            self._fail(exc)
            return False
        return True

    def write_event(self, event):
        try:
            record = {
                "timestamp": datetime.now(timezone.utc).isoformat(),
                "type": "event",
                "sender": event.sender,
                "run_id": event.run_id,
                "sequence": event.sequence,
                "elapsed_ms": event.elapsed_ms,
                "kind": event.kind,
                "kind_name": event.kind_name,
                "payload": event.payload,
            }
        except Exception as exc:
            self._fail(exc)
            return False
        return self.write(record)

    def write_gap(self, gap):
        try:
            record = {
                "timestamp": datetime.now(timezone.utc).isoformat(),
                "type": "gap",
                "sender": gap.sender,
                "run_id": gap.run_id,
                "first": gap.first,
                "last": gap.last,
                "count": gap.count,
            }
        except Exception as exc:
            self._fail(exc)
            return False
        return self.write(record)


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


def missing_gaps(missing, sender, run_id):
    """Group sorted missing sequence numbers into contiguous gap records."""
    gaps = []
    start = previous = None
    for sequence in missing:
        if start is None:
            start = previous = sequence
        elif sequence == previous + 1:
            previous = sequence
        else:
            gaps.append(Gap(sender, run_id, start, previous, previous - start + 1))
            start = previous = sequence
    if start is not None:
        gaps.append(Gap(sender, run_id, start, previous, previous - start + 1))
    return gaps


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


def _export_jsonl(jsonl, method, value, stderr):
    if jsonl is None:
        return
    try:
        getattr(jsonl, method)(value)
    except Exception as exc:
        # Evidence export must never discard an otherwise valid receiver result.
        try:
            print(f"jsonl error={ascii(str(exc))}", file=stderr, flush=True)
        except Exception:
            pass


def receive_once(sock, tracker, stdout=None, stderr=None, jsonl=None):
    """Receive and report one datagram; return its Event, or None if malformed."""
    if stdout is None:
        stdout = sys.stdout
    stderr = sys.stderr if stderr is None else stderr
    event = read_event(sock, stderr)
    if event is None:
        return None
    for gap in tracker.observe(event.sender, event.run_id, event.sequence):
        print(format_gap(gap), file=stdout, flush=True)
        _export_jsonl(jsonl, "write_gap", gap, stderr)
    print(format_event(event), file=stdout, flush=True)
    _export_jsonl(jsonl, "write_event", event, stderr)
    return event


def verify_trial(sock, source, run_id, timeout, stdout=None, stderr=None, jsonl=None):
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
            _export_jsonl(jsonl, "write_event", event, stderr)
    missing = [n for n in range(len(TRIAL_EVENTS)) if n not in received]
    if missing:
        for gap in missing_gaps(missing, source[0], run_id):
            _export_jsonl(jsonl, "write_gap", gap, stderr)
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


def serve(sock, tracker=None, stdout=None, stderr=None, jsonl=None):
    if tracker is None:
        tracker = SequenceTracker()
    while True:
        if jsonl is None:
            receive_once(sock, tracker, stdout, stderr)
        else:
            receive_once(sock, tracker, stdout, stderr, jsonl)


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
    parser.add_argument(
        "--jsonl",
        metavar="PATH",
        help="write decoded events and sequence gaps as JSON Lines to a new file; never overwrite",
    )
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
            jsonl = None
            if args.jsonl is not None:
                jsonl = stack.enter_context(
                    JsonlExporter.open(args.jsonl, sys.stderr)
                )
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
                    if jsonl is None:
                        verify_trial(
                            sock, (str(args.expect_sender), 5001), args.expect_run,
                            timeout
                        )
                    else:
                        verify_trial(
                            sock, (str(args.expect_sender), 5001), args.expect_run,
                            timeout, jsonl=jsonl
                        )
                    if args.require_ack:
                        remaining = max(0, min(2, timeout - (time.monotonic() - started)))
                        verify_ack(sock, (str(args.expect_sender), 5001), args.expect_run,
                                   remaining)
                except PacketError as exc:
                    print(f"verification failed: {exc}", file=sys.stderr)
                    return 1
            else:
                if jsonl is None:
                    serve(sock)
                else:
                    serve(sock, jsonl=jsonl)
    except KeyboardInterrupt:
        return 130 if verifying else 0
    except (OSError, OutputPathError) as exc:
        print("receiver error={}".format(ascii(str(exc))), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
