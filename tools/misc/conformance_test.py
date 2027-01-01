from contextlib import redirect_stdout
import importlib.util
import io
import json
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import types
import unittest
from unittest import mock
import zlib

sys.path.insert(0, str(Path(__file__).resolve().parent))
import conformance as conformance
from kernel_set import KernelSetError, parse_list
import pi_boot_trace as trace
import pi_diagnostics as diagnostics


def checkpoint(stage, *, error=None, detail=0, run=0x01020304, elapsed=100):
    outcome = 1 if error is None else 2
    encoded_error = 0xFF if error is None else error
    body = struct.pack(
        "<4sBBBBIIIIII", b"MTLG", 1, stage, outcome, encoded_error,
        run, stage, elapsed, detail, 0, 0,
    )
    return body[:-4] + struct.pack("<I", zlib.crc32(body[:-4]))


def snapshot(records):
    return b"".join(records).ljust(trace.SIZE, b"\0")


def arm_records(name):
    return [checkpoint(stage, error=error, detail=detail)
            for stage, error, detail in conformance._expected_arm_records(name)]


def load_ethernet_checker():
    unicorn = types.ModuleType("unicorn")
    for name in ("Uc", "UC_ARCH_ARM", "UC_MODE_ARM", "UC_HOOK_MEM_READ", "UC_HOOK_MEM_WRITE"):
        setattr(unicorn, name, object())
    arm_const = types.ModuleType("unicorn.arm_const")
    arm_const.UC_CPU_ARM_1176 = object()
    arm_const.UC_ARM_REG_R2 = object()
    probe = types.ModuleType("check_probe")
    probe.ACT = probe.GPIO = probe.PM = probe.TIMER = 0
    probe.read_symbols = lambda path: {}
    modules = {"unicorn": unicorn, "unicorn.arm_const": arm_const, "check_probe": probe}
    path = Path(__file__).resolve().parents[2] / "tools" / "checks" / "arm" / "check_ethernet.py"
    spec = importlib.util.spec_from_file_location("check_ethernet_under_test", path)
    module = importlib.util.module_from_spec(spec)
    with mock.patch.dict(sys.modules, modules):
        sys.modules[spec.name] = module
        spec.loader.exec_module(module)
    return module


def native_network(run_id=0x01020304):
    return {
        "local_ip": bytes.fromhex("c0000201"),
        "peer_ip": bytes.fromhex("c0000202"),
        "host_mac": bytes.fromhex("020000000002"),
        "run_id": run_id,
    }


def native_frame(source_ip, destination_ip, source_mac, destination_mac,
                 source_port, destination_port, payload, identification):
    udp = struct.pack("!HHHH", source_port, destination_port, len(payload) + 8, 0) + payload
    pseudo = source_ip + destination_ip + b"\0\x11" + udp[4:6] + udp
    checksum = conformance._internet_checksum(pseudo) or 0xFFFF
    udp = udp[:6] + struct.pack("!H", checksum) + udp[8:]
    ip = bytearray(20)
    ip[0] = 0x45
    ip[2:4] = struct.pack("!H", len(udp) + 20)
    ip[4:6] = struct.pack("!H", identification)
    ip[8] = 64
    ip[9] = 17
    ip[12:20] = source_ip + destination_ip
    ip[10:12] = struct.pack("!H", conformance._internet_checksum(bytes(ip)))
    return destination_mac + source_mac + b"\x08\x00" + bytes(ip) + udp


def native_exchange(network, *, challenge_run=None, ack_token=None,
                    ack_magic=conformance.ACK_MAGIC, ack_extra=b"",
                    wrong_peer=False):
    token = bytes(range(20))
    challenge_run = network["run_id"] if challenge_run is None else challenge_run
    challenge = native_frame(
        network["peer_ip"] if not wrong_peer else bytes.fromhex("c0000203"),
        network["local_ip"], network["host_mac"] if not wrong_peer else bytes.fromhex("020000000003"),
        conformance.DEVICE_MAC, 5000, 5001,
        conformance.CHALLENGE_MAGIC + struct.pack("!I", challenge_run) + token, 0x1234)
    ack = native_frame(
        network["local_ip"], network["peer_ip"], conformance.DEVICE_MAC,
        network["host_mac"], 5001, 5000,
        ack_magic + struct.pack("!I", network["run_id"])
        + (token if ack_token is None else ack_token) + ack_extra, 6)
    return {"ok": True, "native_exchange": {
        "challenge_frame_hex": challenge.hex(), "ack_frame_hex": ack.hex()}}


class ConformanceTests(unittest.TestCase):
    def test_x86_disk_copy_gets_kernel_set_without_touching_source(self):
        with tempfile.TemporaryDirectory(dir=Path(__file__).parent) as temporary:
            root = Path(temporary)
            disk = root / "source.img"
            kernel = root / "kernel.bin"
            original_disk = bytes(range(256)) * 4096
            original_kernel = b"kernel" * 10
            disk.write_bytes(original_disk)
            kernel.write_bytes(original_kernel)
            with mock.patch.object(conformance, "DiskSets") as sets, \
                    mock.patch.object(conformance, "_install_stage1") as stage1, \
                    mock.patch.object(conformance, "_install_stage2") as stage2:
                copy = conformance._prepare_x86_disk(disk, kernel, root)
            stage1.assert_called_once_with(copy, root)
            stage2.assert_called_once_with(root, sets.return_value)
            self.assertEqual(disk.read_bytes(), original_disk)
            self.assertEqual(kernel.read_bytes(), original_kernel)
            self.assertEqual(copy.read_bytes(), original_disk)
            sets.return_value.install.assert_called_once_with(kernel, "conformance")

    def test_stage1_rejects_partition_over_legacy_slot(self):
        with tempfile.TemporaryDirectory(dir=Path(__file__).parent) as temporary:
            root = Path(temporary)
            disk = root / "early.img"
            data = bytearray(2048 * 512)
            data[510:512] = b"\x55\xaa"
            data[446 + 4] = 0x0c
            struct.pack_into("<I", data, 446 + 8, 9)
            disk.write_bytes(data)

            def fake_nasm(command, **kwargs):
                output = Path(command[command.index("-o") + 1])
                output.write_bytes(bytes(512 if command[1].endswith("boot_stage1.asm") else 4096))

            with mock.patch.object(conformance.subprocess, "run", side_effect=fake_nasm):
                with self.assertRaises(ValueError):
                    conformance._install_stage1(disk, root)

    def test_kernel_set_parser_rejects_blank_and_comment_lines(self):
        valid = (b"version: test\nkernel: kernel.sys\nsize: 1\n"
                 b"sha256: " + b"0" * 64 + b"\n")
        self.assertEqual(parse_list(valid)["version"], "test")
        for invalid in (b"\n" + valid, b"# comment\n" + valid,
                        valid.replace(b"kernel:", b"\nkernel:", 1)):
            with self.assertRaises(KernelSetError):
                parse_list(invalid)

    def test_serial_requires_exact_sdk_sequence(self):
        good = (conformance.HELLO_COMMAND + "\r\nHello from MantOS!\r\n"
                "process exited\r\nK> ")
        checks, observed = conformance._serial_checks(good.encode())
        self.assertTrue(all(checks.values()))
        self.assertEqual(observed["output"], "Hello from MantOS!")
        legacy = (conformance.HELLO_COMMAND + "\nHello from mrustc!\n"
                  "process exited\nK> ")
        checks, observed = conformance._serial_checks(legacy.encode())
        self.assertFalse(all(checks.values()))
        self.assertTrue(observed["legacy_mrustc_output"])
        invalid = (
            "",
            conformance.HELLO_COMMAND,
            conformance.HELLO_COMMAND + "\nHello\nprocess exited",
            "K> run /bin/hello\nHello from MantOS!\nK> ",
            conformance.HELLO_COMMAND + "\nprefix Hello from MantOS!\nprocess exited\nK> ",
            conformance.HELLO_COMMAND + "\nHello from MantOS!\nnoise\nprocess exited\nK> ",
            conformance.HELLO_COMMAND + "\nprocess exited\nHello from MantOS!\nK> ",
            conformance.HELLO_COMMAND + "\nHello from MantOS!\nprocess exited\nK> extra",
            "K> run /bin/hello\nHello from MantOS!\nprocess exited\nK> run /bin/hello\n"
            "Hello from mrustc!\nprocess exited\nK> ",
        )
        for text in invalid:
            with self.subTest(text=text):
                self.assertFalse(all(conformance._serial_checks(text.encode())[0].values()))

    def test_ethernet_exports_only_verified_events_to_a_fresh_file(self):
        checker = load_ethernet_checker()
        network = checker.Network()
        frames = []
        for sequence, (kind, payload) in enumerate(diagnostics.TRIAL_EVENTS):
            body = diagnostics.HEADER.pack(
                b"MANT", 1, kind, len(payload.encode()), network.run_id,
                sequence, sequence * 10) + payload.encode()
            udp = struct.pack("!HHHH", 5001, 5000, len(body) + 8, 0) + body
            ip = bytearray(20)
            ip[0] = 0x45
            ip[2:4] = struct.pack("!H", len(udp) + 20)
            ip[8] = 64
            ip[9] = 17
            ip[12:20] = network.ips

            def checksum(data):
                if len(data) % 2:
                    data += b"\0"
                total = sum(value for value, in struct.iter_unpack("!H", data))
                while total > 0xFFFF:
                    total = (total >> 16) + (total & 0xFFFF)
                return (~total) & 0xFFFF

            ip[10:12] = struct.pack("!H", checksum(bytes(ip)))
            udp = udp[:6] + struct.pack("!H", checksum(network.ips + b"\0\x11" + udp[4:6] + udp)) + udp[8:]
            frames.append(network.peer + checker.MAC + b"\x08\x00" + bytes(ip) + udp)
            if sequence == 0:
                request = (bytes.fromhex("0001 0800 0604 0002")
                           + checker.MAC + network.ips[:4] + network.peer + network.ips[4:])
                frames.insert(0, network.peer + checker.MAC + b"\x08\x06" + request)
        with tempfile.TemporaryDirectory(dir=Path(__file__).parent) as temporary:
            output = Path(temporary) / "events.json"
            checker.verify_frames(frames, network, output)
            evidence = json.loads(output.read_text())
            self.assertTrue(evidence["ok"])
            self.assertEqual(len(evidence["datagrams"]), 6)
            self.assertEqual(len(evidence["events"]), 6)
            self.assertTrue(all(set(item) == {"hex", "sender"}
                                for item in evidence["datagrams"]))
            conformance.validate_diagnostics(evidence, network.run_id)
            original = output.read_bytes()
            with self.assertRaises(FileExistsError):
                checker.verify_frames(frames, network, output)
            self.assertEqual(output.read_bytes(), original)
            invalid = Path(temporary) / "invalid.json"
            with self.assertRaises(AssertionError):
                checker.verify_frames(frames[:-1], network, invalid)
            self.assertFalse(invalid.exists())

    def test_arm_conformance_invokes_checker_cli_with_timeout(self):
        with tempfile.TemporaryDirectory(dir=Path(__file__).parent) as temporary:
            root = Path(temporary)
            for name in ("image", "elf", "network", "checker"):
                (root / name).write_bytes(b"fixture")
            network = root / "network"
            network.write_bytes(struct.pack("!8s6sI", b"12345678", b"123456", 0x01020304))
            artifacts = {
                "arm_image": {"path": root / "image", "size": 7, "sha256": "image"},
                "arm_elf": {"path": root / "elf", "size": 7, "sha256": "elf"},
                "arm_network": {"path": network, "size": 18, "sha256": "network"},
                "arm_checker": {"path": root / "checker", "size": 7, "sha256": "checker"},
            }
            args = types.SimpleNamespace(python="python", arm_checker=root / "checker",
                                         arm_timeout=12.5)
            completed = subprocess.CompletedProcess([], 1, "out", "err")
            with mock.patch.object(conformance.subprocess, "run", return_value=completed) as run:
                with mock.patch.object(conformance, "_check_unchanged"):
                    result = conformance._run_arm(args, artifacts, root)
            command = run.call_args.args[0]
            self.assertEqual(command[1], str(root / "checker"))
            self.assertNotIn("-c", command)
            self.assertIn("--events-json", command)
            self.assertEqual(run.call_args.kwargs["timeout"], 12.5)
            self.assertEqual(result["status"], "fail")

    def test_all_eleven_arm_snapshots_have_exact_contract(self):
        with tempfile.TemporaryDirectory(dir=Path(__file__).parent) as temporary:
            root = Path(temporary)
            run_id = 0x01020304
            for name, *_ in conformance.ARM_SCENARIOS:
                (root / f"sim-{run_id}-{name}.bin").write_bytes(snapshot(arm_records(name)))
            snapshots, errors = conformance.validate_arm_snapshots(root, run_id)
            self.assertEqual(errors, [])
            self.assertEqual(len(snapshots), 11)
            self.assertEqual([item["scenario"] for item in snapshots],
                             [item[0] for item in conformance.ARM_SCENARIOS])
            for item in snapshots:
                self.assertEqual([(r["stage"], r["error"], r["detail"])
                                  for r in item["records"]],
                                 conformance._expected_arm_records(item["scenario"]))

    def test_stale_torn_missing_and_wrong_trace_files_fail(self):
        with tempfile.TemporaryDirectory(dir=Path(__file__).parent) as temporary:
            root = Path(temporary)
            run_id = 0x01020304
            name = "no-ram"
            path = root / f"sim-{run_id}-{name}.bin"
            path.write_bytes(snapshot(arm_records(name)))
            with self.assertRaisesRegex(ValueError, "stale"):
                trace.decode_trace(path.read_bytes(), expected_run=run_id + 1)
            damaged = bytearray(path.read_bytes())
            damaged[20] ^= 1
            path.write_bytes(damaged)
            snapshots, errors = conformance.validate_arm_snapshots(root, run_id)
            self.assertEqual(snapshots, [])
            self.assertTrue(any("checksum" in error for error in errors))
            path.unlink()
            snapshots, errors = conformance.validate_arm_snapshots(root, run_id)
            self.assertEqual(snapshots, [])
            self.assertTrue(any("file set mismatch" in error for error in errors))

    def test_diagnostic_events_require_all_six_matching_datagrams(self):
        run_id = 0x01020304
        raw = []
        saved = []
        for sequence, (kind, payload) in enumerate(diagnostics.TRIAL_EVENTS):
            event = diagnostics.Event("127.0.0.1", run_id, sequence, sequence * 10,
                                      kind, payload)
            data = diagnostics.HEADER.pack(b"MANT", 1, kind, len(payload.encode()),
                                           run_id, sequence, sequence * 10) + payload.encode()
            raw.append({"hex": data.hex(), "sender": event.sender})
            saved.append(conformance._event_fields(event))
        result = conformance.validate_diagnostics(
            {"ok": True, "datagrams": raw, "events": saved}, run_id)
        self.assertEqual(result["status"], "pass")
        self.assertEqual(result["count"], 6)
        for mutation in ("wrong-run", "missing", "malformed"):
            changed = json.loads(json.dumps(raw))
            captured = json.loads(json.dumps(saved))
            if mutation == "wrong-run":
                data = bytearray.fromhex(changed[0]["hex"])
                data[8:12] = struct.pack("!I", run_id + 1)
                changed[0]["hex"] = data.hex()
            elif mutation == "missing":
                changed.pop()
                captured.pop()
            else:
                changed[0]["hex"] = "00"
            with self.subTest(mutation=mutation):
                with self.assertRaises(ValueError):
                    conformance.validate_diagnostics(
                        {"ok": True, "datagrams": changed, "events": captured}, run_id)

    def test_native_exchange_requires_fresh_matching_challenge_and_ack(self):
        network = native_network()
        capture = native_exchange(network)
        result = conformance.validate_native_exchange(capture, network)
        self.assertEqual(result["status"], "pass")
        self.assertEqual(len(bytes.fromhex(result["challenge_frame_hex"])), 74)
        self.assertEqual(len(bytes.fromhex(result["ack_frame_hex"])), 74)
        mutations = {
            "absent": {"ok": True},
            "malformed": {"ok": True, "native_exchange": {
                "challenge_frame_hex": "not hex", "ack_frame_hex": "00"}},
            "stale-run": native_exchange(network, challenge_run=network["run_id"] + 1),
            "mismatched-token": native_exchange(network, ack_token=bytes(reversed(range(20)))),
            "wrong-peer": native_exchange(network, wrong_peer=True),
            "wrong-magic": native_exchange(network, ack_magic=b"MWACK001"),
            "extra-data": native_exchange(network, ack_extra=b"extra"),
        }
        for name, changed in mutations.items():
            with self.subTest(case=name):
                with self.assertRaises(ValueError):
                    conformance.validate_native_exchange(changed, network)

    def test_native_exchange_rejects_fragmentation_reserved_flag_and_zero_ttl(self):
        network = native_network()
        original = native_exchange(network)
        for case in ("mf", "reserved", "zero-ttl"):
            with self.subTest(case=case):
                changed = json.loads(json.dumps(original))
                frame = bytearray.fromhex(
                    changed["native_exchange"]["challenge_frame_hex"])
                if case == "mf":
                    struct.pack_into("!H", frame, 20, 0x2000)
                elif case == "reserved":
                    struct.pack_into("!H", frame, 20, 0x8000)
                else:
                    frame[22] = 0
                frame[24:26] = b"\0\0"
                struct.pack_into("!H", frame, 24,
                                 conformance._internet_checksum(bytes(frame[14:34])))
                self.assertTrue(conformance._checksum_ok(bytes(frame[14:34])))
                changed["native_exchange"]["challenge_frame_hex"] = frame.hex()
                with self.assertRaises(ValueError):
                    conformance.validate_native_exchange(changed, network)

    def test_arm_native_exchange_is_a_separate_required_gate(self):
        with tempfile.TemporaryDirectory(dir=Path(__file__).parent) as temporary:
            root = Path(temporary)
            for name in ("image", "elf", "network", "checker"):
                (root / name).write_bytes(b"fixture")
            network = native_network()
            (root / "network").write_bytes(
                network["local_ip"] + network["peer_ip"] + network["host_mac"]
                + struct.pack("!I", network["run_id"]))
            artifacts = {
                "arm_image": {"path": root / "image"},
                "arm_elf": {"path": root / "elf"},
                "arm_network": {"path": root / "network"},
                "arm_checker": {"path": root / "checker"},
            }
            args = types.SimpleNamespace(python="python", arm_checker=root / "checker",
                                         arm_timeout=12.5)
            completed = subprocess.CompletedProcess([], 0, "out", "err")
            for capture, expected in ((native_exchange(network), "pass"),
                                      ({"ok": True}, "fail")):
                (root / "arm-events.json").write_text(json.dumps(capture))
                with mock.patch.object(conformance.subprocess, "run", return_value=completed), \
                        mock.patch.object(conformance, "_check_unchanged"), \
                        mock.patch.object(conformance, "validate_arm_snapshots",
                                          return_value=([{}] * 11, [])), \
                        mock.patch.object(conformance, "validate_diagnostics",
                                          return_value={"status": "pass"}):
                    result = conformance._run_arm(args, artifacts, root)
                self.assertEqual(result["native_exchange"]["status"], expected)
                self.assertEqual(result["status"], expected)
                if expected == "fail":
                    self.assertTrue(any("native exchange" in error for error in result["errors"]))

    def test_capability_fixtures_are_independent_and_fail_closed(self):
        artifacts = {
            key: {"path": key, "sha256": f"{key}-hash"}
            for key in ("x86_disk", "x86_kernel", "arm_image", "arm_elf",
                        "arm_network", "arm_checker")
        }
        def fixtures():
            return {"schema": conformance.FIXTURE_SCHEMA, "results": {
                evidence_type: {
                    name: {"status": "pass", "checks": {"observed": True}}
                    for name in conformance.CAPABILITIES
                }
                for evidence_type in conformance.OFFLINE_EVIDENCE_TYPES
            }}

        results = conformance._build_results({}, {}, fixtures(), artifacts)
        self.assertEqual(set(results), set(conformance.CAPABILITIES))
        for name, result in results.items():
            with self.subTest(capability=name):
                self.assertEqual(result["status"], "pass")
                self.assertEqual(result["qemu"]["evidence_type"], "qemu")
                self.assertEqual(result["arm_simulation"]["evidence_type"], "arm_simulation")
                self.assertEqual(result["physical"]["status"], "blocked")
                self.assertEqual(set(result["qemu"]["image_sha256"]),
                                 set(conformance.IMAGE_KEYS["qemu"]))

        for bad_status in ("not_run", "skipped", "fail", "timeout"):
            changed = fixtures()
            changed["results"]["qemu"]["udp"]["status"] = bad_status
            with self.subTest(status=bad_status):
                results = conformance._build_results({}, {}, changed, artifacts)
                self.assertNotEqual(results["udp"]["status"], "pass")
                self.assertEqual(results["udp"]["qemu"]["status"], bad_status)
                self.assertEqual(results["startup"]["status"], "pass")

        changed = fixtures()
        del changed["results"]["arm_simulation"]["file_access"]
        results = conformance._build_results({}, {}, changed, artifacts)
        self.assertEqual(results["file_access"]["arm_simulation"]["status"], "not_run")
        self.assertNotEqual(results["file_access"]["status"], "pass")

        changed = fixtures()
        changed["results"]["qemu"]["startup"].update({"pass": True, "failed": True})
        results = conformance._build_results({}, {}, changed, artifacts)
        self.assertEqual(results["startup"]["qemu"]["status"], "fail")

    def test_capability_evidence_preserves_type_and_image_hashes(self):
        artifacts = {
            key: {"sha256": f"{key}-hash"}
            for key in ("x86_disk", "x86_kernel", "arm_image", "arm_elf",
                        "arm_network", "arm_checker")
        }
        fixtures = {"results": {"qemu": {"udp": {
            "status": "pass", "checks": {"ok": True},
            "evidence_type": "arm_simulation",
            "image_sha256": {"x86_disk": "wrong"},
        }}}}
        results = conformance._build_results({}, {}, fixtures, artifacts)
        evidence = results["udp"]["qemu"]
        self.assertNotEqual(evidence["status"], "pass")
        self.assertEqual(evidence["evidence_type"], "qemu")
        self.assertTrue(any("hash" in error for error in evidence["errors"]))

        physical = conformance._evidence(
            "pass", "physical", checks={"ok": True}, image_sha256={})
        self.assertEqual(physical["status"], "blocked")
        linux = conformance._fixture_evidence(
            {"status": "pass", "checks": {"ok": True},
             "image_sha256": {"linux-fixture": "hash"}},
            "linux_assisted", {}, supplemental=True)
        self.assertEqual(linux["status"], "pass")
        self.assertEqual(linux["image_sha256"], {"linux-fixture": "hash"})
        self.assertNotEqual(linux["evidence_type"], "arm_simulation")

    def test_qemu_startup_and_sdk_hello_are_independent(self):
        with tempfile.TemporaryDirectory(dir=Path(__file__).parent) as temporary:
            root = Path(temporary)
            artifacts = {}
            for key in ("x86_disk", "x86_kernel"):
                path = root / key
                path.write_bytes(key.encode())
                artifacts[key] = conformance._artifact(path)
            checks = {
                "command_echo": True, "output": True, "process_exited": True,
                "prompt_after_exit": True, "sdk_hello": True,
                "qemu_clean_exit": True,
            }
            result = {"checks": checks, "errors": [], "startup_observed": True}
            capabilities = conformance._x86_capability_results(result, artifacts)
            self.assertEqual(capabilities["startup"]["status"], "pass")
            self.assertEqual(capabilities["sdk_hello"]["status"], "pass")
            self.assertEqual(capabilities["udp"]["status"], "not_run")
            self.assertEqual(capabilities["file_access"]["status"], "not_run")

            result["checks"]["sdk_hello"] = False
            capabilities = conformance._x86_capability_results(result, artifacts)
            self.assertEqual(capabilities["startup"]["status"], "pass")
            self.assertNotEqual(capabilities["sdk_hello"]["status"], "pass")
            result["startup_observed"] = False
            capabilities = conformance._x86_capability_results(result, artifacts)
            self.assertNotEqual(capabilities["startup"]["status"], "pass")

    def test_arm_udp_does_not_infer_startup_or_sdk_hello(self):
        artifacts = {
            key: {"sha256": f"{key}-hash"}
            for key in ("arm_image", "arm_elf", "arm_network", "arm_checker")
        }
        result = {
            "returncode": 0,
            "diagnostics": {"status": "pass", "count": 6, "events": [{}] * 6},
            "native_exchange": {
                "status": "pass", "challenge_frame_hex": "00", "ack_frame_hex": "00",
            },
            "stage_errors": {},
        }
        capabilities = conformance._arm_capability_results(result, artifacts)
        self.assertEqual(capabilities["startup"]["status"], "not_run")
        self.assertEqual(capabilities["udp"]["status"], "pass")
        self.assertEqual(capabilities["sdk_hello"]["status"], "not_run")
        self.assertEqual(capabilities["file_access"]["status"], "not_run")
        result["diagnostics"] = {"status": "fail", "error": "missing"}
        capabilities = conformance._arm_capability_results(result, artifacts)
        self.assertEqual(capabilities["startup"]["status"], "not_run")
        self.assertNotEqual(capabilities["udp"]["status"], "pass")

    def test_arm_timeout_cannot_pass_udp_capability(self):
        with tempfile.TemporaryDirectory(dir=Path(__file__).parent) as temporary:
            root = Path(temporary)
            for name in ("image", "elf", "network", "checker"):
                (root / name).write_bytes(b"fixture")
            network = native_network()
            (root / "network").write_bytes(
                network["local_ip"] + network["peer_ip"] + network["host_mac"]
                + struct.pack("!I", network["run_id"]))
            artifacts = {
                "arm_image": {"path": root / "image", "sha256": "image"},
                "arm_elf": {"path": root / "elf", "sha256": "elf"},
                "arm_network": {"path": root / "network", "sha256": "network"},
                "arm_checker": {"path": root / "checker", "sha256": "checker"},
            }
            args = types.SimpleNamespace(
                python="python", arm_checker=root / "checker", arm_timeout=0.01)
            timeout = subprocess.TimeoutExpired([], 0.01)
            with mock.patch.object(conformance.subprocess, "run", side_effect=timeout), \
                    mock.patch.object(conformance, "_check_unchanged"):
                result = conformance._run_arm(args, artifacts, root)
            self.assertEqual(result["status"], "fail")
            self.assertEqual(result["results"]["udp"]["status"], "timeout")
            self.assertNotEqual(result["results"]["udp"]["status"], "pass")
            self.assertTrue(any("timeout" in error for error in result["errors"]))

    def test_qemu_udp_runner_uses_a_fresh_copy_and_reports_probe_failures(self):
        with tempfile.TemporaryDirectory(dir=Path(__file__).parent) as temporary:
            root = Path(temporary)
            disk = root / "disk"
            kernel = root / "kernel"
            disk.write_bytes(bytes(range(256)) * 4096)
            kernel.write_bytes(b"kernel")
            artifacts = {key: conformance._artifact(path) for key, path in
                         (("x86_disk", disk), ("x86_kernel", kernel))}
            args = types.SimpleNamespace(qemu="qemu-test", qemu_timeout=1,
                                         qemu_network_timeout=0.25)
            with mock.patch.object(conformance, "DiskSets"), \
                    mock.patch.object(conformance, "_install_stage1"), \
                    mock.patch.object(conformance, "_install_stage2"), \
                    mock.patch.object(conformance.qemu_network_probe, "new_run_id",
                                   return_value=0x01020304), \
                    mock.patch.object(conformance.qemu_network_probe, "run_qemu",
                                      side_effect=conformance.qemu_network_probe.ProbeError(
                                          "timeout waiting for QEMU Ethernet traffic")) as run:
                result = conformance._run_qemu_udp(args, artifacts, root)
            self.assertEqual(result["run_id"], 0x01020304)
            self.assertEqual(result["status"], "fail")
            self.assertEqual(result["results"]["udp"]["status"], "timeout")
            self.assertNotEqual(result["disk_copy"], str(disk))
            self.assertTrue(result["disk_copy_sha256"])
            self.assertEqual(run.call_args.args[2].run_id, 0x01020304)
            self.assertEqual(run.call_args.args[3], 0.25)
            self.assertIs(run.call_args.kwargs["evidence"], result["evidence"])

    def test_qemu_udp_evidence_requires_fresh_run_exact_peer_and_token_ack(self):
        artifacts = {
            key: {"sha256": f"{key}-hash"}
            for key in ("x86_disk", "x86_kernel")
        }
        evidence = {
            "status": "pass", "run_id": 0x01020304, "event_count": 6,
            "event_sha256": ["event"] * 6, "event_frames_hex": ["event"] * 6,
            "challenge_sha256": "challenge", "challenge_frame_hex": "challenge",
            "ack_sha256": "ack", "ack_frame_hex": "ack", "token_sha256": "token",
            "guest_ip": "10.0.2.15", "peer_ip": "10.0.2.16",
            "guest_mac": "02:00:00:00:00:01", "peer_mac": "02:00:00:00:00:02",
            "ack": "exact-peer-token",
        }
        result = {"run_id": 0x01020304, "returncode": 0, "errors": [],
                  "evidence": evidence}
        udp = conformance._qemu_udp_evidence(result, artifacts)
        self.assertEqual(udp["status"], "pass")
        self.assertEqual(udp["evidence_type"], "qemu")
        self.assertEqual(udp["image_sha256"], {
            "x86_disk": "x86_disk-hash", "x86_kernel": "x86_kernel-hash"})
        for field, value in (("run_id", 0x01020305), ("peer_ip", "10.0.2.17"),
                             ("ack", "not-verified"), ("event_count", 5)):
            changed = dict(result)
            changed["evidence"] = dict(evidence)
            changed["evidence"][field] = value
            with self.subTest(field=field):
                self.assertNotEqual(
                    conformance._qemu_udp_evidence(changed, artifacts)["status"], "pass")
        timed_out = dict(result)
        timed_out.update({"returncode": None, "timeout": True,
                          "evidence": {"status": "fail", "error": "timeout"}})
        self.assertEqual(conformance._qemu_udp_evidence(timed_out, artifacts)["status"],
                         "timeout")

    def test_actual_qemu_udp_failure_overrides_fixture_and_does_not_change_other_results(self):
        artifacts = {
            key: {"sha256": f"{key}-hash"}
            for key in ("x86_disk", "x86_kernel", "arm_image", "arm_elf",
                        "arm_network", "arm_checker")
        }
        fixtures = {"results": {evidence_type: {
            name: {"status": "pass", "checks": {"observed": True}}
            for name in conformance.CAPABILITIES
        } for evidence_type in conformance.OFFLINE_EVIDENCE_TYPES}}
        failed_probe = {"results": {"udp": {
            "status": "fail", "evidence_type": "qemu", "checks": {"probe_exit": False},
            "errors": ["stale run"], "image_sha256": {
                "x86_disk": "x86_disk-hash", "x86_kernel": "x86_kernel-hash"},
        }}}
        results = conformance._build_results({}, {}, fixtures, artifacts, failed_probe)
        self.assertEqual(results["udp"]["qemu"]["status"], "fail")
        self.assertEqual(results["udp"]["arm_simulation"]["status"], "pass")
        self.assertEqual(results["startup"]["status"], "pass")
        self.assertEqual(results["sdk_hello"]["status"], "pass")

    def test_report_includes_independent_opt_in_qemu_udp_target(self):
        with tempfile.TemporaryDirectory(dir=Path(__file__).parent) as temporary:
            root = Path(temporary)
            paths = {}
            artifacts = {}
            for key in ("x86_disk", "x86_kernel", "arm_image", "arm_elf",
                        "arm_network", "arm_checker"):
                path = root / key
                path.write_bytes(key.encode())
                paths[key] = path
                artifacts[key] = conformance._artifact(path)
            serial = {"target": "serial", "status": "pass", "checks": {}, "results": {}}
            arm = {"target": "arm", "status": "pass", "checks": {}, "results": {}}
            udp = {"status": "pass", "evidence_type": "qemu",
                   "checks": {"probe_exit": True}, "errors": [],
                   "image_sha256": {key: artifacts[key]["sha256"]
                                    for key in ("x86_disk", "x86_kernel")}}
            network = {"target": "udp", "status": "pass",
                       "results": {"udp": udp}}
            args = types.SimpleNamespace(
                x86_disk=paths["x86_disk"], x86_kernel=paths["x86_kernel"],
                arm_image=paths["arm_image"], arm_elf=paths["arm_elf"],
                arm_network=paths["arm_network"], arm_checker=paths["arm_checker"],
                work_dir=root, capability_fixtures=None, qemu_network_probe=True)
            with mock.patch.object(conformance, "_run_x86", return_value=serial), \
                    mock.patch.object(conformance, "_run_arm", return_value=arm), \
                    mock.patch.object(conformance, "_run_qemu_udp", return_value=network):
                report = conformance.run_conformance(args)
            self.assertIs(report["qemu_udp"], network)
            self.assertIn(network, report["targets"])
            self.assertEqual(report["results"]["udp"]["qemu"]["status"], "pass")
            self.assertEqual(report["results"]["udp"]["qemu"]["evidence_type"], "qemu")
            self.assertNotEqual(report["results"]["startup"]["status"], "pass")
            self.assertNotEqual(report["results"]["sdk_hello"]["status"], "pass")

    def test_missing_capability_evidence_never_passes(self):
        results = conformance._build_results({}, {})
        self.assertEqual(set(results), set(conformance.CAPABILITIES))
        self.assertNotEqual(conformance._results_status(results), "pass")
        self.assertNotEqual(conformance._results_status({
            name: {"status": "pass"} for name in conformance.CAPABILITIES}), "pass")
        for result in results.values():
            self.assertNotEqual(result["status"], "pass")
            for evidence_type in conformance.OFFLINE_EVIDENCE_TYPES:
                self.assertEqual(result[evidence_type]["status"], "not_run")

    def test_report_exposes_capability_results_and_image_hashes(self):
        with tempfile.TemporaryDirectory(dir=Path(__file__).parent) as temporary:
            root = Path(temporary)
            paths = {}
            artifacts = {}
            for key in ("x86_disk", "x86_kernel", "arm_image", "arm_elf",
                        "arm_network", "arm_checker"):
                path = root / key
                path.write_bytes(key.encode())
                paths[key] = path
                artifacts[key] = conformance._artifact(path)
            qemu = {
                "target": "x86_64 (QEMU)", "status": "pass",
                "checks": {"initial_prompt": True},
                "results": {
                    "startup": {"status": "pass", "evidence_type": "qemu",
                                "checks": {"initial_prompt": True},
                                "image_sha256": {
                                    key: artifacts[key]["sha256"]
                                    for key in ("x86_disk", "x86_kernel")}},
                    "sdk_hello": {"status": "pass", "evidence_type": "qemu",
                                  "checks": {"sdk_hello": True},
                                  "image_sha256": {
                                      key: artifacts[key]["sha256"]
                                      for key in ("x86_disk", "x86_kernel")}},
                },
            }
            arm = {
                "target": "ARMv6 Raspberry Pi 1 Model B+ (Unicorn simulator)",
                "status": "pass", "checks": {"udp": True}, "snapshots": [],
                "results": {
                    "udp": {"status": "pass", "evidence_type": "arm_simulation",
                            "checks": {"udp": True},
                            "image_sha256": {
                                key: artifacts[key]["sha256"]
                                for key in ("arm_image", "arm_elf", "arm_network",
                                            "arm_checker")}},
                },
            }
            fixture = root / "fixtures.json"
            fixture.write_text(json.dumps({"schema": conformance.FIXTURE_SCHEMA,
                "results": {evidence_type: {
                    name: {"status": "pass", "checks": {"fixture": True}}
                    for name in conformance.CAPABILITIES
                } for evidence_type in conformance.OFFLINE_EVIDENCE_TYPES}}))
            args = types.SimpleNamespace(
                x86_disk=paths["x86_disk"], x86_kernel=paths["x86_kernel"],
                arm_image=paths["arm_image"], arm_elf=paths["arm_elf"],
                arm_network=paths["arm_network"], arm_checker=paths["arm_checker"],
                work_dir=root, capability_fixtures=fixture)
            with mock.patch.object(conformance, "_run_x86", return_value=qemu), \
                    mock.patch.object(conformance, "_run_arm", return_value=arm):
                report = conformance.run_conformance(args)
            self.assertEqual(report["schema"], "mantos-wp03-conformance-v2")
            self.assertEqual(report["capability_status"], "pass")
            self.assertEqual(report["status"], "pass")
            self.assertEqual(report["release_status"], "blocked")
            self.assertEqual(report["exit_code"], 0)
            self.assertEqual(set(report["capabilities"]), set(conformance.CAPABILITIES))
            self.assertEqual(report["startup"]["status"], "pass")
            self.assertEqual(report["capabilities"], list(conformance.CAPABILITIES))
            self.assertEqual(report["capability_statuses"]["startup"], "pass")
            self.assertEqual(report["blocked"]["hardware"]["status"], "blocked")
            for name in conformance.CAPABILITIES:
                self.assertEqual(report["results"][name]["physical"]["status"], "blocked")
            self.assertEqual(report["artifacts"]["arm_image"]["sha256"],
                             artifacts["arm_image"]["sha256"])

            args.capability_fixtures = None
            with (mock.patch.object(conformance, "_run_x86", return_value=qemu),
                  mock.patch.object(conformance, "_run_arm", return_value=arm)):
                legacy_report = conformance.run_conformance(args)
            self.assertEqual(legacy_report["offline_status"], "pass")
            self.assertEqual(legacy_report["exit_code"], 0)
            self.assertNotEqual(legacy_report["capability_status"], "pass")
            self.assertEqual(legacy_report["unmet_capability_gates"],
                             list(conformance.CAPABILITIES))

    def test_cli_rejects_missing_artifacts_with_json_and_nonzero_status(self):
        output = tempfile.TemporaryDirectory(dir=Path(__file__).parent)
        self.addCleanup(output.cleanup)
        missing = Path(output.name) / "missing"
        output_text = io.StringIO()
        with redirect_stdout(output_text):
            code = conformance.main([
                "--x86-disk", str(missing), "--x86-kernel", str(missing),
                "--arm-image", str(missing), "--arm-elf", str(missing),
                "--arm-network", str(missing), "--work-dir", output.name,
            ])
        self.assertEqual(code, 1)
        report = json.loads(output_text.getvalue())
        self.assertEqual(report["status"], "fail")
        self.assertEqual(report["schema"], "mantos-wp03-conformance-v2")
        self.assertEqual(report["capability_status"], "fail")
        self.assertEqual(report["unmet_capability_gates"], list(conformance.CAPABILITIES))
        self.assertTrue(report["errors"])


if __name__ == "__main__":
    unittest.main()
