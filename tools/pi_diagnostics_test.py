from contextlib import redirect_stderr, redirect_stdout
from datetime import datetime
import io
import json
from pathlib import Path
import socket
import struct
import tempfile
import threading
import unittest
from unittest.mock import patch

import pi_diagnostics as diagnostics


def make_packet(
    payload=b"ready",
    *,
    magic=b"MANT",
    version=1,
    kind=2,
    run_id=7,
    sequence=0,
    elapsed_ms=123,
    declared_length=None,
):
    if declared_length is None:
        declared_length = len(payload)
    header = diagnostics.HEADER.pack(
        magic,
        version,
        kind,
        declared_length,
        run_id,
        sequence,
        elapsed_ms,
    )
    return header + payload


class DecodeTests(unittest.TestCase):
    def test_decodes_v1_network_bytes(self):
        event = diagnostics.decode_datagram(
            make_packet("héllo".encode("utf-8"), kind=1), "127.0.0.1"
        )
        self.assertEqual(event.sender, "127.0.0.1")
        self.assertEqual(event.run_id, 7)
        self.assertEqual(event.sequence, 0)
        self.assertEqual(event.elapsed_ms, 123)
        self.assertEqual(event.kind, 1)
        self.assertEqual(event.kind_name, "boot")
        self.assertEqual(event.payload, "héllo")

    def test_rejects_malformed_packets(self):
        cases = {
            "short": b"MANT",
            "magic": make_packet(magic=b"NOPE"),
            "version": make_packet(version=2),
            "kind": make_packet(kind=5),
            "short payload": make_packet(declared_length=6),
            "trailing payload": make_packet(declared_length=4),
            "invalid UTF-8": make_packet(b"\xff"),
            "oversized": make_packet(b"x" * (512 - diagnostics.HEADER.size + 1)),
        }
        for name, packet in cases.items():
            with self.subTest(name=name):
                with self.assertRaises(diagnostics.PacketError):
                    diagnostics.decode_datagram(packet)

    def test_output_escapes_control_characters(self):
        event = diagnostics.Event(
            "sender\n", 1, 2, 3, 2, "line\r\n\x00\u2028"
        )
        rendered = diagnostics.format_event(event)
        self.assertNotIn("\n", rendered)
        self.assertNotIn("\r", rendered)
        self.assertNotIn("\x00", rendered)
        self.assertNotIn("\u2028", rendered)


class SequenceTrackerTests(unittest.TestCase):
    def test_tracks_gaps_by_sender_and_run_without_rewinding(self):
        tracker = diagnostics.SequenceTracker()
        self.assertEqual(tracker.observe("a", 1, 0), [])
        gaps = tracker.observe("a", 1, 2)
        self.assertEqual(len(gaps), 1)
        self.assertEqual(
            (gaps[0].first, gaps[0].last, gaps[0].count), (1, 1, 1)
        )
        self.assertEqual(tracker.observe("a", 1, 2), [])
        self.assertEqual(tracker.observe("a", 1, 1), [])
        self.assertEqual(tracker.observe("a", 1, 3), [])
        self.assertEqual(tracker.observe("b", 1, 8), [])
        self.assertEqual(tracker.observe("a", 2, 8), [])
        self.assertEqual(len(tracker.observe("a", 2, 10)), 1)

    def test_sequence_wrap_is_forward_and_gap_safe(self):
        tracker = diagnostics.SequenceTracker()
        tracker.observe("a", 1, 0xFFFFFFFE)
        tracker.observe("a", 1, 0xFFFFFFFF)
        gaps = tracker.observe("a", 1, 1)
        self.assertEqual(len(gaps), 1)
        self.assertEqual(
            (gaps[0].first, gaps[0].last, gaps[0].count), (0, 0, 1)
        )
        self.assertEqual(tracker.observe("a", 1, 2), [])
        self.assertEqual(tracker.observe("a", 1, 0xFFFFFFFF), [])
        self.assertEqual(tracker.observe("a", 1, 3), [])

    def test_stream_state_is_bounded(self):
        tracker = diagnostics.SequenceTracker(max_streams=2)
        for run_id in range(3):
            tracker.observe("a", run_id, 0)
        self.assertEqual(tracker.stream_count, 2)


class ReceiverTests(unittest.TestCase):
    def test_default_receiver_keeps_sequence_state_between_datagrams(self):
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as receiver:
            receiver.bind(("127.0.0.1", 0))
            receiver.settimeout(0.25)
            with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sender:
                for sequence in (0, 2):
                    sender.sendto(make_packet(sequence=sequence), receiver.getsockname())
            stdout = io.StringIO()
            with self.assertRaises(socket.timeout):
                diagnostics.serve(receiver, stdout=stdout)
        self.assertIn("first=1 last=1 count=1", stdout.getvalue())

    def test_malformed_datagram_does_not_end_receive_loop(self):
        test_case = self

        class FakeSocket:
            def __init__(self):
                self.datagrams = iter(
                    [
                        (b"bad", ("127.0.0.1", 1234)),
                        (b"x" * 513, ("127.0.0.1", 1234)),
                        (make_packet(), ("127.0.0.1", 1234)),
                    ]
                )

            def recvfrom(self, size):
                test_case.assertLessEqual(size, 513)
                return next(self.datagrams)

        stdout = io.StringIO()
        stderr = io.StringIO()
        tracker = diagnostics.SequenceTracker()
        sock = FakeSocket()
        self.assertIsNone(
            diagnostics.receive_once(sock, tracker, stdout, stderr)
        )
        self.assertIsNone(
            diagnostics.receive_once(sock, tracker, stdout, stderr)
        )
        event = diagnostics.receive_once(sock, tracker, stdout, stderr)
        self.assertIsNotNone(event)
        self.assertEqual(stderr.getvalue().count("malformed"), 2)
        self.assertIn("sequence=0", stdout.getvalue())

    def test_one_bounded_loopback_datagram(self):
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as receiver:
            receiver.bind(("127.0.0.1", 0))
            receiver.settimeout(2)
            with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sender:
                sender.sendto(make_packet(b"loopback"), receiver.getsockname())
            stdout = io.StringIO()
            stderr = io.StringIO()
            event = diagnostics.receive_once(
                receiver, diagnostics.SequenceTracker(), stdout, stderr
            )
        self.assertEqual(event.payload, "loopback")
        self.assertEqual(event.sender, "127.0.0.1")
        self.assertEqual(stderr.getvalue(), "")
        self.assertIn("payload='loopback'", stdout.getvalue())

    def test_cli_defaults_to_loopback_and_allows_explicit_endpoint(self):
        parser = diagnostics.build_parser()
        defaults = parser.parse_args([])
        self.assertEqual(defaults.bind, "127.0.0.1")
        custom = parser.parse_args(["--bind", "127.0.0.2", "--port", "0"])
        self.assertEqual((custom.bind, custom.port), ("127.0.0.2", 0))
        with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            parser.parse_args(["--port", "65536"])


class JsonlTests(unittest.TestCase):
    @staticmethod
    def socket_with_datagrams(datagrams):
        class FakeSocket:
            def __init__(self):
                self.datagrams = iter(datagrams)

            def recvfrom(self, size):
                if size > diagnostics.MAX_DATAGRAM_SIZE + 1:
                    raise AssertionError("receiver read beyond its datagram limit")
                return next(self.datagrams)

        return FakeSocket()

    def test_writes_events_and_gaps_as_utc_json_lines(self):
        address = ("127.0.0.1", 1234)
        sock = self.socket_with_datagrams([
            (make_packet(sequence=0), address),
            (make_packet(sequence=2), address),
        ])
        with tempfile.TemporaryDirectory(dir=".") as directory:
            path = Path(directory) / "events.jsonl"
            stderr = io.StringIO()
            stdout = io.StringIO()
            with diagnostics.JsonlExporter.open(path, stderr) as exporter:
                tracker = diagnostics.SequenceTracker()
                self.assertIsNotNone(diagnostics.receive_once(
                    sock, tracker, stdout, stderr, exporter
                ))
                self.assertIsNotNone(diagnostics.receive_once(
                    sock, tracker, stdout, stderr, exporter
                ))
            lines = path.read_text(encoding="utf-8").splitlines()

        self.assertEqual(len(lines), 3)
        records = [json.loads(line) for line in lines]
        self.assertEqual([record["type"] for record in records],
                         ["event", "gap", "event"])
        for record in records:
            timestamp = datetime.fromisoformat(record["timestamp"])
            self.assertIsNotNone(timestamp.tzinfo)
            self.assertEqual(timestamp.utcoffset().total_seconds(), 0)
        self.assertEqual(records[0]["sender"], "127.0.0.1")
        self.assertEqual(records[0]["run_id"], 7)
        self.assertEqual(records[0]["sequence"], 0)
        self.assertEqual(records[0]["elapsed_ms"], 123)
        self.assertEqual(records[0]["kind"], 2)
        self.assertEqual(records[0]["kind_name"], "log")
        self.assertEqual(records[0]["payload"], "ready")
        self.assertEqual({key: records[1][key] for key in
                          ("sender", "run_id", "first", "last", "count")},
                         {"sender": "127.0.0.1", "run_id": 7,
                          "first": 1, "last": 1, "count": 1})
        self.assertEqual(records[2]["sequence"], 2)
        self.assertIn("gap sender=", stdout.getvalue())
        self.assertEqual(stderr.getvalue(), "")

    def test_malformed_packets_are_not_exported_and_payload_is_json_safe(self):
        address = ("127.0.0.1", 1234)
        payload = "héllo\r\n\x00\u2028"
        sock = self.socket_with_datagrams([
            (b"bad", address),
            (make_packet(payload.encode("utf-8")), address),
        ])
        with tempfile.TemporaryDirectory(dir=".") as directory:
            path = Path(directory) / "events.jsonl"
            stderr = io.StringIO()
            with diagnostics.JsonlExporter.open(path, stderr) as exporter:
                tracker = diagnostics.SequenceTracker()
                self.assertIsNone(diagnostics.receive_once(
                    sock, tracker, io.StringIO(), stderr, exporter
                ))
                self.assertIsNotNone(diagnostics.receive_once(
                    sock, tracker, io.StringIO(), stderr, exporter
                ))
            lines = path.read_text(encoding="utf-8").splitlines()

        self.assertEqual(len(lines), 1)
        self.assertEqual(json.loads(lines[0])["payload"], payload)
        self.assertNotIn("\r", lines[0])
        self.assertNotIn("\x00", lines[0])
        self.assertNotIn("\u2028", lines[0])
        self.assertIn("malformed", stderr.getvalue())

    def test_cli_rejects_existing_and_invalid_jsonl_paths(self):
        with tempfile.TemporaryDirectory(dir=".") as directory:
            path = Path(directory) / "events.jsonl"
            path.write_text("keep me", encoding="utf-8")
            for output in (path, Path(directory), ""):
                with self.subTest(output=output), \
                        redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
                    self.assertEqual(diagnostics.main(["--port", "0", "--jsonl", str(output)]), 1)
                self.assertEqual(path.read_text(encoding="utf-8"), "keep me")

    def test_write_failure_preserves_receiver_result(self):
        address = ("127.0.0.1", 1234)

        class BrokenStream:
            def write(self, text):
                raise OSError("disk full")

            def close(self):
                pass

        sock = self.socket_with_datagrams([
            (make_packet(), address),
            (make_packet(sequence=1), address),
        ])
        stderr = io.StringIO()
        stdout = io.StringIO()
        exporter = diagnostics.JsonlExporter(BrokenStream(), stderr)
        tracker = diagnostics.SequenceTracker()
        first = diagnostics.receive_once(sock, tracker, stdout, stderr, exporter)
        second = diagnostics.receive_once(sock, tracker, stdout, stderr, exporter)
        self.assertIsNotNone(first)
        self.assertIsNotNone(second)
        self.assertEqual(stdout.getvalue().count("event sender="), 2)
        self.assertIn("jsonl error=", stderr.getvalue())
        self.assertTrue(exporter.failed)
        exporter.close()


class TrialTests(unittest.TestCase):
    def setUp(self):
        self.rx = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.tx = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        for sock in (self.rx, self.tx):
            self.addCleanup(sock.close)
            sock.bind(("127.0.0.1", 0))
        self.output = io.StringIO()

    def send(self, sequence, **overrides):
        if sequence == 0:
            kind, payload = 1, b"MantOS ARMv6 ethernet-v1"
        elif sequence == 1:
            kind, payload = 2, b"LAN9514 link up"
        else:
            kind, payload = 3, b"alive"
        fields = dict(kind=kind, payload=payload, sequence=sequence, elapsed_ms=100 * sequence)
        fields.update(overrides)
        self.tx.sendto(make_packet(**fields), self.rx.getsockname())

    def verify(self):
        return diagnostics.verify_trial(self.rx, self.tx.getsockname(), 7, 0.15, self.output)

    def test_reordered_and_duplicate_events_do_not_hide_missing_sequences(self):
        for seq in (1, 4, 4, 3, 2, 5, 0):
            self.send(seq)
        self.assertEqual([event.sequence for event in self.verify()], list(range(6)))
        self.assertEqual(self.output.getvalue().count("event sender="), 6)

    def test_unrelated_sender_and_wrong_run_cannot_supply_the_boot_event(self):
        self.send(0, run_id=8)
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as other:
            other.sendto(make_packet(b"MantOS ARMv6 ethernet-v1", kind=1), self.rx.getsockname())
        for seq in range(1, 6):
            self.send(seq)
        with self.assertRaisesRegex(diagnostics.PacketError, r"missing sequences \[0\]"):
            self.verify()

    def test_wrong_image_and_conflicting_duplicates_fail_verification(self):
        self.send(0, payload=b"Linux receiver check")
        with self.assertRaisesRegex(diagnostics.PacketError, "unexpected"):
            self.verify()
        self.send(0)
        self.send(0, elapsed_ms=99)
        with self.assertRaisesRegex(diagnostics.PacketError, "unexpected"):
            self.verify()

    def test_out_of_window_and_backwards_times_are_rejected(self):
        self.send(1, elapsed_ms=12000)
        with self.assertRaisesRegex(diagnostics.PacketError, "unexpected"):
            self.verify()
        self.send(0, elapsed_ms=500)
        for seq in range(1, 6):
            self.send(seq)
        with self.assertRaisesRegex(diagnostics.PacketError, "backwards"):
            self.verify()

    def test_unrelated_packets_do_not_extend_deadline(self):
        self.send(0, run_id=8)
        with patch.object(diagnostics.time, "monotonic", side_effect=[0, 0.01, 0.16]):
            with self.assertRaisesRegex(diagnostics.PacketError, "incomplete"):
                self.verify()

    def test_incomplete_cli_parameters_are_refused(self):
        for args in (["--timeout", "3"], ["--expect-run", "7"],
                     ["--expect-sender", "127.0.0.1", "--expect-run", "0"]):
            with self.subTest(args=args), redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                diagnostics.main(args)

    def test_trial_jsonl_exports_missing_gap_ranges(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "trial.jsonl"
            with diagnostics.JsonlExporter.open(path) as exporter:
                for sequence in (0, 3, 4):
                    self.send(sequence)
                with self.assertRaisesRegex(diagnostics.PacketError, r"missing sequences \[1, 2, 5\]"):
                    diagnostics.verify_trial(
                        self.rx, self.tx.getsockname(), 7, 0.15,
                        self.output, io.StringIO(), exporter
                    )
            records = [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines()]

        gaps = [record for record in records if record["type"] == "gap"]
        self.assertEqual(
            [(record["first"], record["last"], record["count"]) for record in gaps],
            [(1, 2, 2), (5, 5, 1)],
        )
        self.assertEqual(len([record for record in records if record["type"] == "event"]), 3)
        self.assertNotIn("gap sender=", self.output.getvalue())

    def test_log_records_missing_packets_and_never_overwrites_evidence(self):
        with tempfile.TemporaryDirectory() as directory:
            log = Path(directory) / "trial.log"
            args = ["--port", "0", "--log", str(log), "--expect-sender", "127.0.0.1",
                    "--expect-run", "41", "--timeout", "1"]
            with redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
                with patch.object(diagnostics.time, "monotonic", side_effect=[0, 2]):
                    self.assertEqual(diagnostics.main(args), 1)
                first = log.read_text(encoding="utf-8")
                self.assertIn("sender=127.0.0.1:5001 run_id=41", first)
                self.assertIn("missing sequences [0, 1, 2, 3, 4, 5]", first)
                self.assertEqual(diagnostics.main(args), 1)
                self.assertEqual(log.read_text(encoding="utf-8"), first)


class AckTests(unittest.TestCase):
    def setUp(self):
        self.rx = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.tx = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        for sock in (self.rx, self.tx):
            self.addCleanup(sock.close)
            sock.bind(("127.0.0.1", 0))
        self.source = self.tx.getsockname()
        self.output = io.StringIO()

    def test_challenge_and_exact_native_ack(self):
        token = b"0123456789abcdefghij"
        with patch.object(diagnostics.os, "urandom", return_value=token):
            result = []
            thread = threading.Thread(target=lambda: result.append(
                diagnostics.verify_ack(self.rx, self.source, 0x01020304, 1, self.output)))
            thread.start()
            self.tx.settimeout(1)
            challenge, _ = self.tx.recvfrom(33)
            self.assertEqual(challenge,
                             b"MTCH0001" + struct.pack("!I", 0x01020304) + token)
            self.tx.sendto(b"MTACK001" + challenge[8:], self.rx.getsockname())
            thread.join(1)
        self.assertFalse(thread.is_alive())
        self.assertEqual(result, [b"MTACK001" + struct.pack("!I", 0x01020304) + token])
        self.assertIn("verified UDP ack", self.output.getvalue())
        self.assertNotIn("verified UDP events", self.output.getvalue())

    def test_invalid_acks_fail_without_accepting_assisted_or_stale_proof(self):
        with patch.object(diagnostics.os, "urandom", return_value=b"x" * 20):
            for reply in (b"MTACK001" + struct.pack("!I", 7) + b"x" * 19,
                          b"MTACK001" + struct.pack("!I", 7) + b"x" * 20 + b"x",
                          b"MWACK001" + struct.pack("!I", 7) + b"x" * 20,
                          b"MTACK001" + struct.pack("!I", 8) + b"x" * 20):
                with self.subTest(reply=reply[:8], length=len(reply)):
                    errors = []
                    def verify():
                        try:
                            diagnostics.verify_ack(self.rx, self.source, 7, 0.1, self.output)
                        except diagnostics.PacketError as exc:
                            errors.append(exc)
                    thread = threading.Thread(target=verify)
                    thread.start()
                    self.tx.settimeout(1)
                    challenge, _ = self.tx.recvfrom(33)
                    self.tx.sendto(reply, self.rx.getsockname())
                    thread.join(1)
                    self.assertFalse(thread.is_alive())
                    self.assertEqual(len(errors), 1)

    def test_other_peer_cannot_supply_ack_and_missing_proof_fails(self):
        errors = []
        def verify():
            try:
                diagnostics.verify_ack(self.rx, self.source, 7, 0.05, self.output)
            except diagnostics.PacketError as exc:
                errors.append(exc)
        thread = threading.Thread(target=verify)
        thread.start()
        self.tx.settimeout(1)
        challenge, _ = self.tx.recvfrom(33)
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as other:
            other.bind(("127.0.0.1", 0))
            other.sendto(b"MTACK001" + challenge[8:], self.rx.getsockname())
        thread.join(1)
        self.assertFalse(thread.is_alive())
        self.assertEqual(len(errors), 1)
        with self.assertRaises(diagnostics.PacketError):
            diagnostics.verify_ack(self.rx, self.source, 7, 0)

    def test_trial_ack_uses_remaining_deadline_and_separate_logs(self):
        for sequence in range(6):
            kind, payload = ((1, b"MantOS ARMv6 ethernet-v1") if sequence == 0 else
                             (2, b"LAN9514 link up") if sequence == 1 else (3, b"alive"))
            self.tx.sendto(make_packet(payload, kind=kind, sequence=sequence,
                                      elapsed_ms=sequence * 100), self.rx.getsockname())
        token = b"y" * 20
        errors = []
        def verify():
            try:
                diagnostics.verify_trial(self.rx, self.source, 7, 1, self.output)
                diagnostics.verify_ack(self.rx, self.source, 7, 1, self.output)
            except diagnostics.PacketError as exc:
                errors.append(exc)
        with patch.object(diagnostics.os, "urandom", return_value=token):
            thread = threading.Thread(target=verify)
            thread.start()
            self.tx.settimeout(1)
            challenge, _ = self.tx.recvfrom(33)
            self.assertEqual(challenge, b"MTCH0001" + struct.pack("!I", 7) + token)
            self.tx.sendto(b"MTACK001" + challenge[8:], self.rx.getsockname())
            thread.join(1)
        self.assertFalse(thread.is_alive())
        self.assertEqual(errors, [])
        self.assertIn("verified UDP events", self.output.getvalue())
        self.assertIn("verified UDP ack", self.output.getvalue())

    def test_require_ack_rejects_unsafe_or_incomplete_arguments(self):
        valid = ["--require-ack", "--bind", "127.0.0.1", "--expect-sender",
                 "127.0.0.2", "--expect-run", "7"]
        cases = [["--require-ack"],
                 valid[:-4] + ["--port", "5001"] + valid[-4:],
                 valid[:2] + valid[4:],
                 ["--require-ack", "--bind", "0.0.0.0", "--expect-sender",
                  "127.0.0.2", "--expect-run", "7"],
                 ["--require-ack", "--bind", "192.168.1.2", "--expect-sender",
                  "192.168.2.2", "--expect-run", "7"],
                 ["--require-ack", "--bind", "127.0.0.1", "--expect-sender",
                  "192.168.1.2", "--expect-run", "7"]]
        for args in cases:
            with self.subTest(args=args), redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                diagnostics.main(args)


if __name__ == "__main__":
    unittest.main()
