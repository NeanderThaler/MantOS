"""Offline-only tests for the Linux-assisted wire diagnostic."""

import argparse
from contextlib import redirect_stderr
from io import StringIO
import math
import os
from pathlib import Path
import socket
import stat
import struct
import subprocess
import unittest
from unittest import mock

import pi_diagnostics as diagnostics
import pi_wire_test as wire


RUN_ID = 42


def make_packet(sequence, **overrides):
    kind, _label, payload, fixture_ms = wire.EXPECTED_EVENTS[sequence]
    fields = {
        "kind": kind,
        "payload": payload.encode("utf-8"),
        "run_id": RUN_ID,
        "sequence": sequence,
        "elapsed_ms": fixture_ms,
    }
    fields.update(overrides)
    return diagnostics.HEADER.pack(
        b"MANT", 1, fields["kind"], len(fields["payload"]), fields["run_id"],
        fields["sequence"], fields["elapsed_ms"],
    ) + fields["payload"]


FIXTURE_DATA = b"".join(
    struct.pack("!H", len(make_packet(sequence))) + make_packet(sequence)
    for sequence in range(6)
)


class ValidationTests(unittest.TestCase):
    def test_expected_fixture_is_complete(self):
        self.assertEqual(len(wire.EXPECTED_EVENTS), 6)
        self.assertEqual(wire.EXPECTED_EVENTS[0][2:], (
            "MantOS ARMv6 Linux-assisted wire test", 0,
        ))
        self.assertEqual(wire.EXPECTED_EVENTS[1][1:], (
            "link_up", "Linux eth0 transport", 1,
        ))
        self.assertTrue(all(
            event[1:] == ("alive", "wire test alive", fixture_ms)
            for event, fixture_ms in zip(wire.EXPECTED_EVENTS[2:], wire.FIXTURE_TIMES[2:])
        ))

    def test_endpoint_scope_and_run_id_validation(self):
        self.assertEqual(
            wire.validate_endpoints("192.168.178.36", "192.168.178.27"),
            ("192.168.178.36", "192.168.178.27"),
        )
        self.assertEqual(
            wire.validate_endpoints("127.0.0.1", "127.0.0.2"),
            ("127.0.0.1", "127.0.0.2"),
        )
        invalid = (
            ("127.0.0.1", "192.168.178.27"),
            ("192.168.178.36", "10.0.0.27"),
            ("8.8.8.8", "192.168.178.27"),
            ("192.168.178.36", "192.168.178.36/24"),
        )
        for local, peer in invalid:
            with self.subTest(local=local, peer=peer), self.assertRaises(wire.WireError):
                wire.validate_endpoints(local, peer)
        for value in ("0", "4294967296", "not-a-number"):
            with self.subTest(value=value), self.assertRaises(argparse.ArgumentTypeError):
                wire.run_id(value)

    def test_timeout_must_be_finite_and_positive(self):
        for value in ("0", "-1", "nan", "inf", "-inf"):
            with self.subTest(value=value), self.assertRaises(argparse.ArgumentTypeError):
                wire.timeout(value)
        self.assertEqual(wire.timeout("0.25"), 0.25)
        self.assertFalse(math.isnan(wire.timeout("1")))

    def test_cli_rejects_invalid_values_without_network_access(self):
        cases = (
            ["send", "--local", "127.0.0.1", "--peer", "127.0.0.2", "--run-id", "0", "--payload", "x"],
            ["receive", "--local", "127.0.0.1", "--peer", "127.0.0.2", "--run-id", "1", "--timeout", "nan"],
        )
        for args in cases:
            with self.subTest(args=args), redirect_stderr(StringIO()):
                with self.assertRaises(SystemExit):
                    wire.build_parser().parse_args(args)


class RecordTests(unittest.TestCase):
    def test_six_exact_binary_records_are_decoded_unchanged(self):
        records = wire.decode_records(FIXTURE_DATA, RUN_ID)
        self.assertEqual(len(records), 6)
        self.assertEqual(records, [make_packet(sequence) for sequence in range(6)])
        self.assertEqual(
            [diagnostics.decode_datagram(record).elapsed_ms for record in records],
            list(wire.FIXTURE_TIMES),
        )

    def test_wrong_count_truncation_and_fixture_values_fail(self):
        bad_inputs = (
            FIXTURE_DATA[:-1],
            struct.pack("!H", 20),
            FIXTURE_DATA + make_packet(0),
            FIXTURE_DATA.replace(make_packet(2), make_packet(2, elapsed_ms=300), 1),
            FIXTURE_DATA.replace(make_packet(2), make_packet(2, payload=b"other"), 1),
        )
        for data in bad_inputs:
            with self.subTest(length=len(data)), self.assertRaises(wire.WireError):
                wire.decode_records(data, RUN_ID)
        with self.assertRaisesRegex(wire.WireError, "run ID mismatch"):
            wire.decode_records(FIXTURE_DATA, RUN_ID + 1)

    def test_elf_path_is_regular_non_setuid_local_file(self):
        path = Path("payload")
        info = mock.Mock(st_mode=stat.S_IFREG | 0o755)
        opened = mock.mock_open(read_data=b"\x7fELFtest")
        with mock.patch.object(Path, "lstat", return_value=info), \
                mock.patch.object(Path, "open", opened):
            self.assertEqual(wire.trusted_elf(path), path.absolute())
            self.assertEqual(info.st_mode & (stat.S_ISUID | stat.S_ISGID), 0)
        with mock.patch.object(Path, "lstat", return_value=info), \
                mock.patch.object(Path, "open", mock.mock_open(read_data=b"not an ELF")):
            with self.assertRaisesRegex(wire.WireError, "not a local ELF"):
                wire.trusted_elf(path)
        if os.name == "posix":
            with mock.patch.object(
                Path, "lstat", return_value=mock.Mock(st_mode=stat.S_IFREG | 0o644)
            ), \
                    mock.patch.object(Path, "open", mock.mock_open(read_data=b"\x7fELF")):
                with self.assertRaisesRegex(wire.WireError, "not executable"):
                    wire.trusted_elf(path)

    def test_subprocess_is_single_bounded_unargumented_execution(self):
        completed = mock.Mock(returncode=0, stdout=FIXTURE_DATA)
        info = mock.Mock(st_mode=stat.S_IFREG | 0o755)
        path = Path("payload")
        with mock.patch.object(Path, "lstat", return_value=info), \
                mock.patch.object(Path, "open", mock.mock_open(read_data=b"\x7fELFtest")), \
                mock.patch.object(wire.subprocess, "run", return_value=completed) as run:
            records = wire.load_records(path, RUN_ID, 3)
        self.assertEqual(len(records), 6)
        run.assert_called_once_with(
            [str(path.absolute())],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            timeout=3,
            check=False,
        )


class FakeSocket:
    def __init__(self, incoming=()):
        self.incoming = list(incoming)
        self.bound = None
        self.connected = None
        self.sent = []
        self.timeouts = []

    def __enter__(self):
        return self

    def __exit__(self, *args):
        return False

    def bind(self, address):
        self.bound = address

    def connect(self, address):
        self.connected = address

    def settimeout(self, value):
        self.timeouts.append(value)

    def recvfrom(self, maximum):
        if not self.incoming:
            raise socket.timeout()
        data, address = self.incoming.pop(0)
        if len(data) > maximum:
            raise AssertionError("receive buffer was too small")
        return data, address

    def send(self, data):
        self.sent.append(data)
        return len(data)


class ExchangeTests(unittest.TestCase):
    def setUp(self):
        self.output = StringIO()

    def test_receive_validates_six_then_sends_only_one_challenge(self):
        source = ("127.0.0.1", wire.SENDER_PORT)
        incoming = [(make_packet(sequence), source) for sequence in range(6)]
        token = b"r" * wire.CONTROL_TOKEN_SIZE

        def random_bytes(size):
            self.assertEqual(size, wire.CONTROL_TOKEN_SIZE)
            return token

        sock = FakeSocket(incoming + [
            (wire._pack_control(wire.ACK_MAGIC, RUN_ID, token), source),
        ])
        with mock.patch.object(wire.socket, "socket", return_value=sock), \
                mock.patch.object(wire.os, "urandom", side_effect=random_bytes), \
                mock.patch.object(wire.time, "monotonic", side_effect=[0, 1] * 20):
            wire.run_receive("127.0.0.1", "127.0.0.1", RUN_ID, 60, self.output)
        self.assertEqual(sock.bound, ("127.0.0.1", wire.RECEIVER_PORT))
        self.assertEqual(sock.connected, ("127.0.0.1", wire.SENDER_PORT))
        self.assertEqual(len(sock.sent), 1)
        self.assertEqual(sock.sent[0], wire._pack_control(wire.CHALLENGE_MAGIC, RUN_ID, token))
        self.assertEqual(len(sock.sent[0]), wire.CONTROL_SIZE)
        self.assertIn("two-way result=PASS", self.output.getvalue())
        self.assertEqual(self.output.getvalue().count(" kind="), 6)

    def test_wrong_challenge_acknowledgement_fails(self):
        source = ("127.0.0.1", wire.SENDER_PORT)
        incoming = [(make_packet(sequence), source) for sequence in range(6)]
        incoming.append((
            wire._pack_control(wire.ACK_MAGIC, RUN_ID, b"x" * wire.CONTROL_TOKEN_SIZE),
            source,
        ))
        sock = FakeSocket(incoming)
        with mock.patch.object(wire.socket, "socket", return_value=sock), \
                mock.patch.object(wire.os, "urandom", return_value=b"y" * wire.CONTROL_TOKEN_SIZE), \
                mock.patch.object(wire.time, "monotonic", side_effect=[0, 1] * 20):
            with self.assertRaisesRegex(wire.WireError, "does not match"):
                wire.run_receive("127.0.0.1", "127.0.0.1", RUN_ID, 60, self.output)
        self.assertEqual(len(sock.sent), 1)

    def test_sender_validates_challenge_and_sends_distinct_ack(self):
        token = b"c" * wire.CONTROL_TOKEN_SIZE
        sock = FakeSocket([
            (wire._pack_control(wire.CHALLENGE_MAGIC, RUN_ID, token), ("127.0.0.1", wire.RECEIVER_PORT)),
        ])
        with mock.patch.object(wire, "load_records", return_value=[make_packet(n) for n in range(6)]), \
                mock.patch.object(wire.socket, "socket", return_value=sock), \
                mock.patch.object(wire.time, "sleep") as sleep, \
                mock.patch.object(wire.time, "monotonic", side_effect=[0, 1] * 20):
            wire.run_send("127.0.0.1", "127.0.0.1", RUN_ID, "payload", 60, self.output)
        self.assertEqual(sock.bound, ("127.0.0.1", wire.SENDER_PORT))
        self.assertEqual(sock.connected, ("127.0.0.1", wire.RECEIVER_PORT))
        self.assertEqual(sock.sent[:6], [make_packet(n) for n in range(6)])
        self.assertEqual(sock.sent[6], wire._pack_control(wire.ACK_MAGIC, RUN_ID, token))
        self.assertNotEqual(sock.sent[6], sock.sent[0])
        self.assertEqual(len(sock.sent), 7)
        self.assertEqual([call.args[0] for call in sleep.call_args_list], [0.001, 0.3, 0.3, 0.3, 0.3])
        self.assertEqual(self.output.getvalue().count(" kind="), 6)
        self.assertIn("two-way result=PASS", self.output.getvalue())

    def test_bad_source_run_sequence_or_control_is_rejected(self):
        source = ("127.0.0.2", wire.SENDER_PORT)
        cases = (
            [ (make_packet(0), source) ],
            [ (make_packet(0, run_id=RUN_ID + 1), ("127.0.0.1", wire.SENDER_PORT)) ],
            [ (make_packet(1), ("127.0.0.1", wire.SENDER_PORT)) ],
        )
        for incoming in cases:
            with self.subTest(incoming=incoming[0]), \
                    mock.patch.object(wire.socket, "socket", return_value=FakeSocket(incoming)), \
                    mock.patch.object(wire.time, "monotonic", side_effect=[0, 1] * 20):
                with self.assertRaises(wire.WireError):
                    wire.run_receive("127.0.0.1", "127.0.0.1", RUN_ID, 60, self.output)

    def test_timeout_and_malformed_control_messages_fail(self):
        source = ("127.0.0.1", wire.SENDER_PORT)
        with mock.patch.object(wire.socket, "socket", return_value=FakeSocket()), \
                mock.patch.object(wire.time, "monotonic", side_effect=[0, 1]):
            with self.assertRaisesRegex(wire.WireError, "timeout"):
                wire.run_receive("127.0.0.1", "127.0.0.1", RUN_ID, 60, self.output)
        invalid_controls = (
            (b"short", source),
            (wire._pack_control(wire.CHALLENGE_MAGIC, RUN_ID, b"x" * 20), source),
            (wire._pack_control(wire.ACK_MAGIC, RUN_ID + 1, b"x" * 20), source),
            (wire._pack_control(wire.ACK_MAGIC, RUN_ID, b"x" * 20), ("127.0.0.2", wire.SENDER_PORT)),
        )
        for data, address in invalid_controls:
            with self.subTest(data=data, address=address), \
                    mock.patch.object(wire.time, "monotonic", side_effect=[0, 1]):
                with self.assertRaises(wire.WireError):
                    wire._receive_control(
                        FakeSocket([(data, address)]), 60, source,
                        wire.ACK_MAGIC, RUN_ID,
                    )

    def test_main_reports_failure_without_network_when_scope_is_invalid(self):
        args = [
            "receive", "--local", "127.0.0.1", "--peer", "192.168.178.36",
            "--run-id", "9",
        ]
        with mock.patch.object(wire.socket, "socket") as sock, redirect_stderr(StringIO()) as error:
            self.assertEqual(wire.main(args), 1)
        sock.assert_not_called()
        self.assertIn("result=FAIL", error.getvalue())
        self.assertIn("run=9", error.getvalue())


if __name__ == "__main__":
    unittest.main()
