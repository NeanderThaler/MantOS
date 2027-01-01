import io
import socket
import struct
import threading
import unittest

from tools.qemu import qemu_network_probe as probe


class ScriptedSocket:
    def __init__(self, incoming=b"", timeout_error=False):
        self.incoming = bytearray(incoming)
        self.sent = bytearray()
        self.timeout_error = timeout_error

    def settimeout(self, _timeout):
        pass

    def recv(self, length):
        if self.timeout_error:
            raise socket.timeout()
        if not self.incoming:
            raise AssertionError("scripted socket exhausted")
        length = min(length, len(self.incoming))
        data = bytes(self.incoming[:length])
        del self.incoming[:length]
        return data

    def sendall(self, data):
        self.sent.extend(data)


def framed(frame):
    return struct.pack("!I", len(frame)) + frame


class QemuNetworkProbeTest(unittest.TestCase):
    def setUp(self):
        self.config = probe.make_config(run_id=0x01020304)

    def test_config_has_explicit_peer_and_nonzero_run_id(self):
        config = probe.make_config()
        self.assertNotEqual(config.run_id, 0)
        self.assertEqual(config.guest_ip, "10.0.2.15")
        self.assertEqual(config.peer_ip, "10.0.2.16")
        self.assertEqual(config.peer_mac.hex(":"), "02:00:00:00:00:02")
        self.assertTrue(config.record.startswith(b"MQT1 10.0.2.16 "))
        self.assertTrue(config.record.endswith(b"\0"))
        with self.assertRaises(probe.ProbeError):
            probe.make_config(run_id=0)
        with self.assertRaises(probe.ProbeError):
            probe.make_config(peer_ip="10.0.3.16")
        with self.assertRaises(probe.ProbeError):
            probe.make_config(peer_mac=self.config.guest_mac)

    def test_six_event_frames_decode_with_exact_profile(self):
        previous_elapsed = -1
        for sequence in range(6):
            elapsed = sequence * 300
            frame = probe.make_event_frame(self.config, sequence, elapsed)
            info = probe.parse_udp_frame(frame)
            self.assertIsNotNone(info)
            self.assertTrue(probe._matches_endpoints(info, self.config, True))
            run_id, actual_sequence, actual_elapsed, kind, payload = (
                probe._event_from_frame(frame, self.config))
            self.assertEqual(run_id, self.config.run_id)
            self.assertEqual(actual_sequence, sequence)
            self.assertEqual(actual_elapsed, elapsed)
            self.assertGreaterEqual(elapsed, previous_elapsed)
            self.assertEqual((kind, payload), probe.EXPECTED_EVENTS[sequence])
            previous_elapsed = elapsed

    def test_successful_trial_captures_all_events_and_verifies_ack(self):
        guest, peer = socket.socketpair()
        self.addCleanup(guest.close)
        self.addCleanup(peer.close)
        errors = []

        def send_guest_events():
            try:
                for sequence in range(6):
                    peer.sendall(framed(probe.make_event_frame(
                        self.config, sequence, sequence * 100)))
                challenge = probe.read_frame(peer, probe.time.monotonic() + 2)
                info = probe.parse_udp_frame(challenge)
                self.assertTrue(probe._matches_endpoints(info, self.config, False))
                self.assertEqual(info.payload[:8], probe.CHALLENGE_MAGIC)
                self.assertEqual(info.payload[8:12], struct.pack("!I", self.config.run_id))
                token = info.payload[12:]
                self.assertEqual(len(token), 20)
                ack = probe.make_ack_frame(self.config, token)
                peer.sendall(framed(ack))
            except Exception as exc:  # surfaced in the main test thread
                errors.append(exc)

        thread = threading.Thread(target=send_guest_events)
        thread.start()
        output = io.StringIO()
        evidence = {}
        events = probe.verify_trial(guest, self.config, timeout=2, output=output,
                                    evidence=evidence)
        thread.join(timeout=2)
        self.assertFalse(thread.is_alive())
        self.assertEqual(errors, [])
        self.assertEqual([event[1] for event in events], list(range(6)))
        self.assertEqual(evidence["status"], "pass")
        self.assertEqual(evidence["run_id"], self.config.run_id)
        self.assertEqual(evidence["event_count"], 6)
        self.assertEqual(len(evidence["event_sha256"]), 6)
        self.assertEqual(len(evidence["event_frames_hex"]), 6)
        self.assertTrue(evidence["challenge_frame_hex"])
        self.assertTrue(evidence["ack_frame_hex"])
        self.assertEqual(evidence["ack"], "exact-peer-token")
        self.assertEqual(len(evidence["token_sha256"]), 64)
        self.assertIn("ack=exact-peer-token", output.getvalue())

    def test_stale_run_is_rejected_before_a_challenge(self):
        stale = probe.make_config(run_id=self.config.run_id + 1)
        frame = probe.make_event_frame(stale, 0, 0)
        sock = ScriptedSocket(framed(frame))
        with self.assertRaisesRegex(probe.ProbeError, "stale MANT run ID"):
            probe.verify_trial(sock, self.config, timeout=1)
        self.assertEqual(sock.sent, b"")

    def test_wrong_sequence_endpoint_and_checksum_are_rejected(self):
        payload = b"QEMU network probe alive"
        mant = probe.MANT_HEADER.pack(
            b"MANT", 1, 3, len(payload), self.config.run_id, 6, 0) + payload
        wrong_sequence = probe.make_udp_frame(
            self.config, self.config.guest_mac, self.config.guest_ip,
            probe.GUEST_PORT, self.config.peer_mac, self.config.peer_ip,
            probe.PEER_PORT, mant)
        with self.assertRaisesRegex(probe.ProbeError, "outside 0..5"):
            probe.verify_trial(ScriptedSocket(framed(wrong_sequence)), self.config, 1)

        other_peer = probe.make_config(peer_ip="10.0.2.17", run_id=self.config.run_id)
        wrong_peer = probe.make_event_frame(other_peer, 0, 0)
        with self.assertRaisesRegex(probe.ProbeError, "peer"):
            probe.verify_trial(ScriptedSocket(framed(wrong_peer)), self.config, 1)

        bad_checksum = bytearray(probe.make_event_frame(self.config, 0, 0))
        bad_checksum[40] ^= 1
        self.assertIsNone(probe.parse_udp_frame(bytes(bad_checksum)))

    def test_parser_rejects_fragments_and_zero_ttl(self):
        frame = bytearray(probe.make_event_frame(self.config, 0, 0))
        for offset, value in ((20, 0x2000), (20, 0x8000), (22, 0)):
            changed = bytearray(frame)
            if offset == 20:
                struct.pack_into("!H", changed, offset, value)
            else:
                changed[offset] = value
            struct.pack_into("!H", changed, 24,
                             probe.internet_checksum(bytes(changed[14:34])))
            with self.subTest(offset=offset, value=value):
                self.assertIsNone(probe.parse_udp_frame(bytes(changed)))

    def test_timeout_is_a_failure_not_a_pass(self):
        guest, peer = socket.socketpair()
        self.addCleanup(guest.close)
        self.addCleanup(peer.close)
        with self.assertRaisesRegex(probe.ProbeError, "timeout"):
            probe.verify_trial(guest, self.config, timeout=0.01)

    def test_ack_with_wrong_token_is_rejected(self):
        guest, peer = socket.socketpair()
        self.addCleanup(guest.close)
        self.addCleanup(peer.close)
        errors = []

        def send_bad_ack():
            try:
                for sequence in range(6):
                    peer.sendall(framed(probe.make_event_frame(
                        self.config, sequence, sequence * 100)))
                challenge = probe.read_frame(peer, probe.time.monotonic() + 2)
                info = probe.parse_udp_frame(challenge)
                token = bytearray(info.payload[12:])
                token[0] ^= 1
                ack = probe.make_ack_frame(self.config, token)
                peer.sendall(framed(ack))
            except Exception as exc:
                errors.append(exc)

        thread = threading.Thread(target=send_bad_ack)
        thread.start()
        with self.assertRaisesRegex(probe.ProbeError, "token mismatch"):
            probe.verify_trial(guest, self.config, timeout=2)
        thread.join(timeout=2)
        self.assertFalse(thread.is_alive())
        self.assertEqual(errors, [])

    def test_qemu_command_is_loopback_only_and_snapshot_only(self):
        arguments = probe.qemu_arguments("mantoshdd.img", 45678, self.config)
        self.assertIn("snapshot=on", arguments[arguments.index("-drive") + 1])
        netdev = arguments[arguments.index("-netdev") + 1]
        self.assertIn("connect=127.0.0.1:45678", netdev)
        self.assertNotIn("user", netdev)
        fw_cfg = arguments[arguments.index("-fw_cfg") + 1]
        self.assertEqual(fw_cfg, f"name={probe.FW_CFG_NAME},string={self.config.text}")
        device = arguments[arguments.index("-device") + 1]
        self.assertIn(self.config.guest_mac.hex(":"), device)


if __name__ == "__main__":
    unittest.main()
