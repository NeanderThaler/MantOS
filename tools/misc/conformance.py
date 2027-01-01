#!/usr/bin/env python3
"""Run fresh, offline WP03 x86 and ARM conformance checks.

Usage (all artifact paths are explicit):
  python3 tools/misc/conformance.py --x86-disk DISK --x86-kernel KERNEL \
    --arm-image IMAGE --arm-elf ELF --arm-network NETWORK \
    --arm-checker tools/checks/arm/check_ethernet.py --work-dir RUN_PARENT \
    [--qemu-network-probe]

The JSON report is written to stdout.  Exit status is zero only when the
fresh offline x86 and ARM target gates pass.  The independent capability
status is fail-closed; the optional QEMU E1000 UDP probe has its own target
and run ID. Physical hardware and non-loopback UDP remain explicitly
blocked/unverified and are not implied by either status.
"""

import argparse
from datetime import datetime, timezone
import hashlib
import io
import json
import math
import os
from pathlib import Path
import shutil
import stat
import struct
import subprocess
import sys
import tempfile
import time
import uuid

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "pi"))
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "qemu"))
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools"))
sys.path.insert(0, str(Path(__file__).resolve().parent))
import pi_boot_trace
import pi_diagnostics
import qemu_network_probe
from kernel_set import DiskSets, KernelSetError


PROMPT = "K> "
HELLO_COMMAND = "K> run /bin/hello"
SDK_HELLO = "Hello from MantOS!"
ARM_DT = 0x1000000
ARM_ENDPOINTS = 0x020102
ARM_SCENARIOS = (
    ("no-ram", 1, 5, 0x105),
    ("reserved", 1, 5, 0x105),
    ("bad-dma", 1, 5, 0x105),
    ("no-mail", 2, 0, 0x100),
    ("stuck-reset", 3, 0, 0x100),
    ("no-hub", 3, 0, 0x100),
    ("stuck-channel", 4, 0, 0x100),
    ("wrong-nic", 4, 5, 0x105),
    ("link-down", 5, 7, 0x107),
    ("tx-stall", 6, 2, 0x102),
    ("link-up", 6, None, 1),
)
QEMU_KEYS = (
    "sendkey r-u-n-spc",
    "sendkey shift-7",
    "sendkey b-i-n",
    "sendkey shift-7",
    "sendkey h-e-l-l-o-ret",
)
CAPABILITIES = ("startup", "sdk_hello", "udp", "file_access")
EVIDENCE_TYPES = ("qemu", "arm_simulation", "linux_assisted", "physical")
OFFLINE_EVIDENCE_TYPES = ("qemu", "arm_simulation")
RESULT_STATUSES = ("pass", "fail", "skipped", "not_run", "timeout", "blocked")
STATUS_ALIASES = {
    "skip": "skipped",
    "success": "pass",
    "passed": "pass",
    "error": "fail",
    "missing": "not_run",
    "not-run": "not_run",
    "not run": "not_run",
    "timed_out": "timeout",
    "timed-out": "timeout",
}
FIXTURE_SCHEMA = "mantos-wp03-capability-fixtures-v1"
IMAGE_KEYS = {
    "qemu": ("x86_disk", "x86_kernel"),
    "arm_simulation": ("arm_image", "arm_elf", "arm_network", "arm_checker"),
    "linux_assisted": (),
    "physical": (),
}


def _regular(path):
    raw = os.path.abspath(os.fspath(path))
    if raw.startswith(("//", "\\\\")):
        raise ValueError(f"expected a local file, not a network path: {path}")
    candidate = Path(raw)
    if os.name == "nt":
        reserved = candidate.is_reserved() if hasattr(candidate, "is_reserved") else os.path.isreserved(candidate)
        if reserved or ":" in str(candidate)[len(candidate.drive):]:
            raise ValueError(f"device name or alternate stream is not allowed: {path}")
    elif candidate.parts[1:2] and candidate.parts[1] in ("dev", "proc", "sys"):
        raise ValueError(f"device and kernel paths are not allowed: {path}")
    for component in (*reversed(candidate.parents), candidate):
        info = component.lstat()
        attrs = getattr(info, "st_file_attributes", 0)
        if stat.S_ISLNK(info.st_mode) or attrs & stat.FILE_ATTRIBUTE_REPARSE_POINT:
            raise ValueError(f"symlink or reparse point not allowed: {component}")
    info = candidate.lstat()
    if not stat.S_ISREG(info.st_mode):
        raise ValueError(f"not a regular local file: {candidate}")
    return candidate


def _artifact(path):
    path = _regular(path)
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return {"path": str(path), "size": path.stat().st_size,
            "sha256": digest.hexdigest()}


def _check_unchanged(artifacts, keys, errors):
    for key in keys:
        before = artifacts[key]
        try:
            after = _artifact(before["path"])
            if after["sha256"] != before["sha256"] or after["size"] != before["size"]:
                errors.append(f"artifact changed during run: {before['path']}")
        except (OSError, ValueError) as exc:
            errors.append(f"artifact changed or unreadable after run: {before['path']}: {exc}")


def _install_stage1(disk, run_dir):
    """Install the source stage 1 without changing the partition table."""
    root = Path(__file__).resolve().parents[2]
    stage = run_dir / "stage1.bin"
    loader = run_dir / "stage1_loader.bin"
    subprocess.run(["nasm", str(root / "boot/stage1/boot_stage1.asm"),
                    "-f", "bin", "-o", str(stage)], cwd=root, check=True,
                   stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    subprocess.run(["nasm", str(root / "boot/stage1/stage1_loader.asm"),
                    "-f", "bin", "-o", str(loader)], cwd=root, check=True,
                   stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    data = bytearray(disk.read_bytes())
    if len(data) < 512 or data[510:512] != b"\x55\xaa":
        raise ValueError("disk has no valid MBR")
    image = stage.read_bytes()
    if len(image) > 512 or any(image[446:510]):
        raise ValueError("stage 1 exceeds the MBR code area")
    import struct
    start = None
    for index in range(4):
        entry = data[446 + index * 16:462 + index * 16]
        if entry[4] in (0x0b, 0x0c):
            start = struct.unpack_from("<I", entry, 8)[0]
            break
    # LBA 1 through 1024 is the legacy recovery image.
    legacy_end = 1 + 1024
    if start is None or start < legacy_end + 8 or start * 512 > len(data):
        raise ValueError("FAT32 partition must leave the legacy slot and continuation space")
    continuation = loader.read_bytes()
    if len(continuation) > 4096:
        raise ValueError("stage 1 continuation exceeds eight sectors")
    data[:446] = image[:446].ljust(446, b"\0")
    offset = (start - 8) * 512
    data[offset:offset + 4096] = continuation.ljust(4096, b"\0")
    disk.write_bytes(data)


def _install_stage2(run_dir, sets, prekernel=True, defines=()):
    root = Path(__file__).resolve().parents[2]
    stage = run_dir / "stage2.bin"
    subprocess.run(["nasm", "-f", "bin", *defines, "-o", str(stage),
                    "boot/stage2/boot_stage2.asm"], cwd=root, check=True,
                   stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    if stage.stat().st_size > 4096:
        raise ValueError("stage 2 exceeds its 4096-byte boot area")
    sets.copy_in(stage, "/BOOT2.SYS")
    if prekernel:
        prekernel = root / "kernel.sys"
        if not prekernel.is_file():
            raise ValueError("build bootkernel before preparing the PC disk")
        sets.copy_in(prekernel, "/KERNEL.SYS")


def _prepare_x86_disk(disk, kernel, run_dir, version="conformance",
                      disk_name="boot-disk.raw", mcopy=None):
    disk = _regular(disk)
    kernel = _regular(kernel)
    if kernel.stat().st_size == 0:
        raise ValueError("kernel must not be empty")
    copy = run_dir / disk_name
    shutil.copyfile(disk, copy)
    try:
        _install_stage1(copy, run_dir)
        sets = DiskSets(copy, mcopy=mcopy)
        _install_stage2(run_dir, sets)
        sets.install(kernel, version)
    except (KernelSetError, OSError, subprocess.SubprocessError) as error:
        raise ValueError(f"cannot install boot files: {error}") from error
    return copy


def _serial_checks(data):
    text = data.decode("utf-8", "replace")
    lines = [line.rstrip("\r\n") for line in text.splitlines()]
    expected = [HELLO_COMMAND, SDK_HELLO, "process exited", PROMPT]
    complete = any(lines[index:index + len(expected)] == expected
                   for index in range(len(lines) - len(expected) + 1))
    checks = {
        "command_echo": HELLO_COMMAND in lines,
        "output": SDK_HELLO in lines,
        "process_exited": "process exited" in lines,
        "prompt_after_exit": complete,
        "sdk_hello": complete,
    }
    observations = {
        "output": SDK_HELLO if SDK_HELLO in lines else "",
        "legacy_mrustc_output": "Hello from mrustc!" in lines,
        "text": text,
    }
    return checks, observations


def _wait_serial(path, process, deadline, predicate, description):
    while time.monotonic() < deadline:
        if path.exists():
            data = path.read_bytes()
            if predicate(data):
                return data
        if process.poll() is not None:
            raise RuntimeError(f"QEMU exited with {process.returncode} before {description}")
        time.sleep(0.05)
    raise TimeoutError(f"timeout waiting for {description}")


def _stop_process(process):
    if process is None or process.poll() is not None:
        return
    process.terminate()
    try:
        process.wait(timeout=2)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait(timeout=2)


def _target(label, evidence_type):
    return {"target": label, "evidence_type": evidence_type,
            "status": "fail", "checks": {}, "errors": []}


def _image_hashes(artifacts, keys):
    hashes = {}
    for key in keys:
        item = artifacts.get(key)
        if not isinstance(item, dict):
            continue
        digest = item.get("sha256")
        if not digest and item.get("path"):
            try:
                digest = _artifact(item["path"])["sha256"]
            except (OSError, ValueError):
                continue
        if digest:
            hashes[key] = digest
    return hashes


def _checks_pass(checks):
    return (isinstance(checks, dict) and bool(checks)
            and all(value is True for value in checks.values()))


def _evidence(status, evidence_type, *, checks=None, errors=None,
              image_sha256=None, reason=None, supplemental=False):
    raw_status = status
    if isinstance(errors, str):
        errors = [errors]
    errors = list(errors or [])
    if status not in RESULT_STATUSES:
        status = "fail"
        errors.append(f"invalid result status: {raw_status}")
    if evidence_type not in EVIDENCE_TYPES:
        evidence_type = "physical"
        errors.append("invalid evidence type")
    if evidence_type == "physical" and status in ("pass", "not_run"):
        status = "blocked"
        if "physical Pi evidence is unavailable in this offline harness" not in errors:
            errors.append("physical Pi evidence is unavailable in this offline harness")
    if checks is not None and not isinstance(checks, dict):
        checks = {}
        errors.append("checks must be an object")
    checks = dict(checks or {})
    if image_sha256 is not None and not isinstance(image_sha256, dict):
        errors.append("image_sha256 must be an object")
        image_sha256 = {}
    if status == "pass":
        required_hashes = set() if supplemental else set(IMAGE_KEYS.get(evidence_type, ()))
        hash_error = ((supplemental and not image_sha256)
                      or (not supplemental and set(image_sha256 or {}) != required_hashes))
        if not _checks_pass(checks) or errors or hash_error:
            status = "fail"
            errors.append("passing evidence requires image hashes, nonempty true checks and no errors")
    result = {
        "status": status,
        "evidence_type": evidence_type,
        "checks": checks,
        "errors": errors,
    }
    if image_sha256 is not None:
        result["image_sha256"] = dict(image_sha256)
        result["image_hashes"] = dict(image_sha256)
    if reason is not None:
        result["reason"] = reason
    return result


def _record_stage_error(result, stage, message):
    if message not in result["errors"]:
        result["errors"].append(message)
    stage_errors = result.setdefault("stage_errors", {}).setdefault(stage, [])
    if message not in stage_errors:
        stage_errors.append(message)


def _evidence_passes(result):
    return (isinstance(result, dict) and result.get("status") == "pass"
            and result.get("evidence_type") in OFFLINE_EVIDENCE_TYPES
            and not result.get("errors") and _checks_pass(result.get("checks"))
            and set(result.get("image_sha256") or {}) == set(IMAGE_KEYS[result["evidence_type"]])
            and not any(result.get(flag) for flag in
                        ("missing", "skipped", "failed", "timed_out", "timeout")))


def _failure_status(checks, errors):
    if _checks_pass(checks) and not errors:
        return "pass"
    if any("timeout" in str(error).lower() or "timed out" in str(error).lower()
           for error in errors):
        return "timeout"
    return "fail"


def _not_run(evidence_type, reason, image_sha256=None):
    return _evidence("not_run", evidence_type, image_sha256=image_sha256,
                     reason=reason)


def _evidence_types():
    return {
        "qemu": "Offline x86-64 emulation and serial evidence only.",
        "arm_simulation": "Offline deterministic ARM1176 simulation only.",
        "linux_assisted": "Supplemental Linux-hosted evidence; not native MantOS boot or Ethernet proof.",
        "physical": "Physical Raspberry Pi evidence; blocked in this offline harness.",
    }


def _load_fixtures(path):
    if path is None:
        return {}
    path = _regular(path)
    try:
        fixtures = json.loads(path.read_text())
    except (OSError, ValueError) as exc:
        raise ValueError(f"cannot read capability fixtures: {exc}") from exc
    if not isinstance(fixtures, dict):
        raise ValueError("capability fixtures must be a JSON object")
    if fixtures.get("schema", FIXTURE_SCHEMA) != FIXTURE_SCHEMA:
        raise ValueError(f"unsupported capability fixture schema: {fixtures.get('schema')}")
    return fixtures


def _capability_status(evidence):
    required = [evidence.get(name) for name in OFFLINE_EVIDENCE_TYPES]
    if all(_evidence_passes(item) and item.get("evidence_type") == name
           for item, name in zip(required, OFFLINE_EVIDENCE_TYPES)):
        return "pass"
    statuses = [item.get("status", "not_run") if isinstance(item, dict) else "not_run"
                for item in required]
    for status in ("timeout", "fail", "skipped", "not_run", "blocked"):
        if status in statuses:
            return status
    return "fail"


def _results_status(results):
    if not isinstance(results, dict) or any(
            not isinstance(results.get(name), dict) for name in CAPABILITIES):
        return "fail"
    statuses = [results[name].get("status", "not_run") for name in CAPABILITIES]
    if all(status == "pass" for status in statuses):
        for name in CAPABILITIES:
            item = results[name]
            if not all(
                    _evidence_passes(item.get(evidence_type))
                    and item[evidence_type].get("evidence_type") == evidence_type
                    for evidence_type in OFFLINE_EVIDENCE_TYPES):
                return "fail"
        return "pass"
    for status in ("timeout", "fail", "skipped", "not_run", "blocked"):
        if status in statuses:
            return status
    return "fail"


def _fixture_evidence(raw, expected_type, hashes, supplemental=False):
    if isinstance(raw, str):
        raw = {"status": raw}
    if not isinstance(raw, dict):
        return _evidence("fail", expected_type, errors="fixture result must be an object",
                         image_sha256=hashes)
    errors = raw.get("errors", [])
    if isinstance(errors, str):
        errors = [errors]
    if not isinstance(errors, list):
        errors = [str(errors)]
    else:
        errors = list(errors)
    checks = raw.get("checks", {})
    if not isinstance(checks, dict):
        checks = {}
        errors.append("checks must be an object")
    status = raw.get("status")
    if status is None and ("passed" in raw or "ok" in raw):
        status = "pass" if raw.get("passed", raw.get("ok")) is True else "fail"
    if status is None:
        status = "not_run"
        errors.append("fixture result has no explicit status")
    elif isinstance(status, str):
        status = STATUS_ALIASES.get(status.strip().lower(), status.strip().lower())
    else:
        status = "fail"
        errors.append("fixture status must be a string")
    if (raw.get("ok") is False or raw.get("passed") is False
            or raw.get("success") is False):
        status = "fail"
    if raw.get("timed_out") or raw.get("timeout"):
        status = "timeout"
    elif raw.get("failed"):
        status = "fail"
    elif (raw.get("skipped") or raw.get("skip")) and status in ("pass", "not_run"):
        status = "skipped"
    elif raw.get("missing") and status == "pass":
        status = "not_run"
    reported_type = raw.get("evidence_type", raw.get("type", expected_type))
    if isinstance(reported_type, str):
        reported_type = {
            "arm": "arm_simulation", "arm-sim": "arm_simulation",
            "arm-simulator": "arm_simulation", "arm_simulator": "arm_simulation",
            "linux": "linux_assisted", "linux-assisted": "linux_assisted",
            "pi": "physical", "physical_pi": "physical", "raspberry_pi": "physical",
        }.get(reported_type.strip().lower(), reported_type.strip().lower())
    if reported_type != expected_type:
        errors.append(f"expected {expected_type} evidence, got {reported_type}")
        if status == "pass":
            status = "fail"
    supplied_hashes = raw.get("image_sha256", raw.get("image_hashes"))
    output_hashes = hashes
    if supplemental:
        output_hashes = supplied_hashes if isinstance(supplied_hashes, dict) else {}
    if supplied_hashes is not None:
        if not isinstance(supplied_hashes, dict):
            errors.append("image_sha256 must be an object")
        else:
            if not supplemental and set(supplied_hashes) != set(hashes):
                errors.append("fixture image hash set does not match the artifacts")
            for key, digest in supplied_hashes.items():
                if key in hashes and hashes[key] != digest:
                    errors.append(f"fixture image hash mismatch for {key}")
            if status == "pass" and errors:
                status = "fail"
    result = _evidence(status, expected_type, checks=checks, errors=errors,
                       image_sha256=output_hashes, reason=raw.get("reason"),
                       supplemental=supplemental)
    if reported_type != expected_type:
        result["reported_evidence_type"] = reported_type
    return result


def _fixture_sections(fixtures):
    if not isinstance(fixtures, dict):
        raise ValueError("capability fixtures must be an object")
    container = fixtures.get("results", fixtures.get("capabilities", fixtures))
    if not isinstance(container, dict):
        raise ValueError("fixture results must be an object")
    sections = {name: {} for name in EVIDENCE_TYPES}
    aliases = {
        "qemu": "qemu", "arm_simulation": "arm_simulation",
        "arm": "arm_simulation", "arm-sim": "arm_simulation",
        "arm-simulator": "arm_simulation", "arm_simulator": "arm_simulation",
        "linux_assisted": "linux_assisted", "linux-assisted": "linux_assisted",
        "physical": "physical", "pi": "physical", "physical_pi": "physical",
        "raspberry_pi": "physical",
    }
    for raw_name, section in container.items():
        name = aliases.get(raw_name)
        if name is None:
            continue
        if not isinstance(section, dict):
            raise ValueError(f"fixture evidence section {raw_name} must be an object")
        for capability, raw in section.items():
            if capability in CAPABILITIES:
                sections[name][capability] = raw
    for capability in CAPABILITIES:
        if capability not in container:
            continue
        raw = container[capability]
        if not isinstance(raw, dict):
            if isinstance(raw, str) and raw.strip().lower() in STATUS_ALIASES:
                sections["qemu"][capability] = raw
                sections["arm_simulation"][capability] = raw
            continue
        if any(key in raw for key in EVIDENCE_TYPES):
            for raw_name, value in raw.items():
                name = aliases.get(str(raw_name).strip().lower())
                if name is not None:
                    sections[name][capability] = value
        elif any(key in raw for key in ("status", "checks", "errors", "evidence_type", "type")):
            reported = raw.get("evidence_type", raw.get("type"))
            if reported is None:
                sections["qemu"][capability] = raw
            else:
                name = aliases.get(str(reported).strip().lower())
                if name is not None:
                    sections[name][capability] = raw
        else:
            for raw_name, value in raw.items():
                name = aliases.get(raw_name)
                if name is not None:
                    sections[name][capability] = value
    return sections


def _build_results(x86, arm, fixtures=None, artifacts=None, qemu_udp=None):
    x86 = x86 if isinstance(x86, dict) else {}
    arm = arm if isinstance(arm, dict) else {}
    artifacts = artifacts if isinstance(artifacts, dict) else {}
    fixture_sections = _fixture_sections(fixtures or {})
    hashes = {
        "qemu": _image_hashes(artifacts, ("x86_disk", "x86_kernel")),
        "arm_simulation": _image_hashes(
            artifacts, ("arm_image", "arm_elf", "arm_network", "arm_checker")),
        "linux_assisted": {},
        "physical": {},
    }
    supplied_hashes = (fixtures or {}).get("artifacts", {})
    if supplied_hashes:
        if not isinstance(supplied_hashes, dict):
            raise ValueError("fixture artifacts must be an object")
        for key, expected in supplied_hashes.items():
            if key not in artifacts or not isinstance(expected, dict) \
                    or expected.get("sha256") != artifacts[key].get("sha256"):
                raise ValueError(f"fixture artifact hash mismatch for {key}")
    results = {}
    for name in CAPABILITIES:
        evidence = {}
        for evidence_type in OFFLINE_EVIDENCE_TYPES:
            target = x86 if evidence_type == "qemu" else arm
            if (name == "udp" and evidence_type == "qemu"
                    and isinstance(qemu_udp, dict)):
                target_results = qemu_udp.get("results", {})
                actual = target_results.get(name) if isinstance(target_results, dict) else None
                if actual is None:
                    evidence[evidence_type] = _evidence(
                        "fail", "qemu", errors="QEMU UDP producer returned no result",
                        image_sha256=hashes[evidence_type])
                else:
                    evidence[evidence_type] = _fixture_evidence(
                        actual, evidence_type, hashes[evidence_type])
                    if isinstance(actual, dict) and isinstance(actual.get("probe"), dict):
                        evidence[evidence_type]["probe"] = dict(actual["probe"])
                continue
            target_results = target.get("results", target)
            actual = target_results.get(name) if isinstance(target_results, dict) else None
            if isinstance(actual, str):
                actual = {"status": actual}
            elif actual is not None and not isinstance(actual, dict):
                actual = {"status": "fail", "errors": ["invalid capability result"]}
            fixture = fixture_sections[evidence_type].get(name)
            actual_missing = actual is None or (
                isinstance(actual, dict) and actual.get("status") == "not_run"
                and not actual.get("errors") and not actual.get("checks")
                and not any(actual.get(flag) for flag in
                            ("missing", "skipped", "failed", "timed_out", "timeout")))
            if fixture is not None and actual_missing:
                evidence[evidence_type] = _fixture_evidence(
                    fixture, evidence_type, hashes[evidence_type])
            elif actual is not None:
                evidence[evidence_type] = _fixture_evidence(
                    actual, evidence_type, hashes[evidence_type])
            else:
                evidence[evidence_type] = _not_run(
                    evidence_type, f"{evidence_type} capability result is missing.",
                    hashes[evidence_type])
        for evidence_type in ("linux_assisted", "physical"):
            fixture = fixture_sections[evidence_type].get(name)
            if fixture is not None:
                evidence[evidence_type] = _fixture_evidence(
                    fixture, evidence_type, hashes[evidence_type], supplemental=True)
            elif evidence_type == "physical":
                evidence[evidence_type] = _evidence(
                    "blocked", "physical",
                    reason="No Pi access or hardware launcher is permitted; "
                           "physical Pi success is not claimed.")
            else:
                evidence[evidence_type] = _not_run(
                    "linux_assisted",
                    "No Linux-assisted run was supplied; this is not native MantOS evidence.")
        results[name] = {
            "status": _capability_status(evidence),
            "required_evidence": list(OFFLINE_EVIDENCE_TYPES),
            **evidence,
        }
    return results


def _qemu_udp_evidence(result, artifacts):
    """Convert the independent E1000 trial into fail-closed capability evidence."""
    result = result if isinstance(result, dict) else {}
    artifacts = artifacts if isinstance(artifacts, dict) else {}
    hashes = _image_hashes(artifacts, ("x86_disk", "x86_kernel"))
    evidence = result.get("evidence") if isinstance(result.get("evidence"), dict) else {}
    raw_errors = result.get("errors") or []
    errors = [raw_errors] if isinstance(raw_errors, str) else list(raw_errors)
    if result.get("timeout"):
        errors.append("QEMU E1000 UDP probe timeout")
    if evidence.get("status") != "pass":
        errors.append(evidence.get("error") or "QEMU E1000 UDP probe did not pass")
    checks = {
        "probe_exit": type(result.get("returncode")) is int and result["returncode"] == 0,
        "six_events": evidence.get("status") == "pass"
            and evidence.get("event_count") == len(qemu_network_probe.EXPECTED_EVENTS)
            and len(evidence.get("event_sha256") or []) == len(qemu_network_probe.EXPECTED_EVENTS),
        "fresh_run": (evidence.get("status") == "pass"
                      and evidence.get("run_id") == result.get("run_id")
                      and isinstance(evidence.get("run_id"), int)
                      and evidence["run_id"] != 0),
        "exact_peer": evidence.get("status") == "pass"
            and evidence.get("guest_ip") == qemu_network_probe.GUEST_IP
            and evidence.get("peer_ip") == qemu_network_probe.PEER_IP
            and evidence.get("guest_mac") == qemu_network_probe.GUEST_MAC.hex(":")
            and evidence.get("peer_mac") == qemu_network_probe.PEER_MAC.hex(":"),
        "exact_token_ack": evidence.get("status") == "pass"
            and evidence.get("ack") == "exact-peer-token"
            and bool(evidence.get("token_sha256"))
            and bool(evidence.get("challenge_sha256"))
            and bool(evidence.get("ack_sha256")),
    }
    status = _failure_status(checks, errors)
    result_evidence = _evidence(
        status, "qemu", checks=checks, errors=errors, image_sha256=hashes,
        reason=None if status == "pass" else
        "QEMU E1000 loopback UDP evidence is unavailable or invalid")
    result_evidence["probe"] = {
        key: evidence[key] for key in (
            "run_id", "event_count", "event_sha256", "event_frames_hex",
            "challenge_sha256", "challenge_frame_hex", "ack_sha256", "ack_frame_hex",
            "token_sha256", "ack", "guest_ip", "peer_ip", "guest_mac", "peer_mac",
        ) if key in evidence
    }
    return result_evidence


def _x86_capability_results(result, artifacts):
    result = result if isinstance(result, dict) else {}
    artifacts = artifacts if isinstance(artifacts, dict) else {}
    hashes = _image_hashes(artifacts, ("x86_disk", "x86_kernel"))
    checks = result.get("checks", {})
    stage_errors = result.get("stage_errors", {})
    artifact_errors = stage_errors.get("artifacts", [])
    startup_errors = (stage_errors.get("startup", [])
                      + stage_errors.get("shutdown", []) + artifact_errors)
    sdk_errors = (stage_errors.get("sdk_hello", [])
                  + stage_errors.get("shutdown", []) + artifact_errors)
    if not stage_errors:
        startup_errors = sdk_errors = result.get("errors", [])
    startup_checks = {"initial_prompt": result.get("startup_observed") is True}
    sdk_names = ("command_echo", "output", "process_exited", "prompt_after_exit", "sdk_hello")
    sdk_checks = {name: checks.get(name) is True for name in sdk_names}
    sdk_checks["qemu_clean_exit"] = checks.get("qemu_clean_exit") is True
    return {
        "startup": _evidence(
            _failure_status(startup_checks, startup_errors), "qemu",
            checks=startup_checks, errors=startup_errors, image_sha256=hashes),
        "sdk_hello": _evidence(
            _failure_status(sdk_checks, sdk_errors), "qemu",
            checks=sdk_checks, errors=sdk_errors, image_sha256=hashes),
        "udp": _not_run("qemu", "QEMU UDP producer is not connected.", hashes),
        "file_access": _not_run("qemu", "QEMU file-access producer is not connected.", hashes),
    }


def _arm_capability_results(result, artifacts):
    result = result if isinstance(result, dict) else {}
    artifacts = artifacts if isinstance(artifacts, dict) else {}
    hashes = _image_hashes(artifacts, ("arm_image", "arm_elf", "arm_network", "arm_checker"))
    stage_errors = result.get("stage_errors", {})
    artifact_errors = stage_errors.get("artifacts", [])
    checker_exit = type(result.get("returncode")) is int and result["returncode"] == 0
    checker_errors = stage_errors.get("checker", [])
    udp_checks = {
        "checker_exit": checker_exit,
        "diagnostics": (
            isinstance(result.get("diagnostics"), dict)
            and result["diagnostics"].get("status") == "pass"
            and result["diagnostics"].get("count") == 6
            and isinstance(result["diagnostics"].get("events"), list)
            and len(result["diagnostics"]["events"]) == 6),
        "native_exchange": (
            isinstance(result.get("native_exchange"), dict)
            and result["native_exchange"].get("status") == "pass"
            and bool(result["native_exchange"].get("challenge_frame_hex"))
            and bool(result["native_exchange"].get("ack_frame_hex"))),
    }
    udp_errors = list(artifact_errors) + list(checker_errors)
    if not checker_exit and not checker_errors:
        udp_errors.append("ARM checker did not exit successfully")
    for name in ("diagnostics", "native_exchange"):
        if udp_checks[name] is not True:
            detail = (result.get(name, {}) if isinstance(result.get(name), dict) else {})
            udp_errors.append(f"{name}: {detail.get('error', 'evidence did not pass')}")
    return {
        "startup": _not_run(
            "arm_simulation", "ARM startup producer is not connected.", hashes),
        "sdk_hello": _not_run(
            "arm_simulation", "ARM SDK Hello producer is not connected.", hashes),
        "udp": _evidence(
            _failure_status(udp_checks, udp_errors), "arm_simulation",
            checks=udp_checks, errors=udp_errors, image_sha256=hashes),
        "file_access": _not_run(
            "arm_simulation", "ARM file-access producer is not connected.", hashes),
    }


def _run_qemu_udp(args, artifacts, run_dir):
    """Run the opt-in E1000 probe without reusing serial/HMP evidence."""
    result = _target("x86_64 E1000 loopback UDP",
                     "fresh isolated QEMU E1000 socket-netdev evidence")
    config = qemu_network_probe.make_config(
        run_id=qemu_network_probe.new_run_id(),
        guest_timeout_ms=max(1_000, min(60_000,
            int(getattr(args, "qemu_timeout", 60.0) * 1000))),
    )
    result["run_id"] = config.run_id
    result["evidence"] = {}
    output, error = io.StringIO(), io.StringIO()
    process_copy = None
    try:
        udp_dir = run_dir / "qemu-udp"
        udp_dir.mkdir()
        process_copy = _prepare_x86_disk(
            artifacts["x86_disk"]["path"], artifacts["x86_kernel"]["path"], udp_dir)
        result["disk_copy"] = str(process_copy)
        result["disk_copy_sha256"] = _artifact(process_copy)["sha256"]
        result["returncode"] = qemu_network_probe.run_qemu(
            args.qemu, process_copy, config,
            getattr(args, "qemu_network_timeout", 20.0),
            output=output, error=error, evidence=result["evidence"],
        )
    except qemu_network_probe.ProbeError as exc:
        result["errors"].append(f"QEMU E1000 UDP probe: {exc}")
        if "timeout" in str(exc).lower() or "timed out" in str(exc).lower():
            result["timeout"] = True
    except (OSError, ValueError, subprocess.SubprocessError) as exc:
        result["errors"].append(f"QEMU E1000 UDP probe: {type(exc).__name__}: {exc}")
    finally:
        result["stdout"] = output.getvalue()
        result["stderr"] = error.getvalue()
        if process_copy is not None:
            _check_unchanged(artifacts, ("x86_disk", "x86_kernel"), result["errors"])
        udp_evidence = _qemu_udp_evidence(result, artifacts)
        result["results"] = {"udp": udp_evidence}
        result["status"] = ("pass" if udp_evidence["status"] == "pass"
                            and not result["errors"] else "fail")
    return result


def _run_x86(args, artifacts, run_dir, run_id):
    result = _target("x86_64 (QEMU)", "fresh isolated QEMU serial/HMP evidence")
    serial = run_dir / "x86-serial.log"
    process = None
    monitor_stderr_path = run_dir / "x86-monitor.stderr"
    monitor_stderr = None
    try:
        copy = _prepare_x86_disk(artifacts["x86_disk"]["path"],
                                 artifacts["x86_kernel"]["path"], run_dir)
        command = [
            args.qemu, "-display", "none", "-monitor", "stdio",
            "-serial", f"file:{serial}",
            "-drive", f"file={copy},format=raw,snapshot=on",
            "-netdev", "user,id=net0,restrict=on",
            "-device", "e1000,netdev=net0",
        ]
        result["command"] = command
        result["disk_copy"] = str(copy)
        result["disk_copy_sha256"] = _artifact(copy)["sha256"]
        result["kernel_set"] = "current"
        result["kernel_size"] = artifacts["x86_kernel"]["size"]
        monitor_stderr = monitor_stderr_path.open("xb")
        process = subprocess.Popen(
            command, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL,
            stderr=monitor_stderr, bufsize=0, shell=False,
            start_new_session=os.name != "nt",
        )
        deadline = time.monotonic() + args.qemu_timeout
        _wait_serial(serial, process, deadline, lambda data: PROMPT.encode() in data,
                     "the initial K> prompt")
        result["startup_observed"] = True
        for index, key in enumerate(QEMU_KEYS):
            process.stdin.write(key.encode("ascii") + b"\n")
            process.stdin.flush()
            if index + 1 < len(QEMU_KEYS):
                time.sleep(0.25)
        _wait_serial(serial, process, deadline,
                     lambda data: _serial_checks(data)[0]["prompt_after_exit"],
                     "the post-hello prompt")
        result["sdk_hello_observed"] = True
        process.stdin.write(b"quit\n")
        process.stdin.flush()
        process.wait(timeout=5)
        result["checks"]["qemu_clean_exit"] = process.returncode == 0
        if process.returncode != 0:
            _record_stage_error(result, "sdk_hello", f"QEMU exit status {process.returncode}")
    except subprocess.TimeoutExpired:
        _record_stage_error(result, "shutdown", "QEMU shutdown timeout")
    except TimeoutError as exc:
        stage = "startup" if not result.get("startup_observed") else "sdk_hello"
        _record_stage_error(result, stage, str(exc))
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as exc:
        stage = "startup" if not result.get("startup_observed") else "sdk_hello"
        _record_stage_error(result, stage, f"{type(exc).__name__}: {exc}")
    finally:
        _stop_process(process)
        if process is not None and process.stdin is not None:
            try:
                process.stdin.close()
            except OSError:
                pass
        if monitor_stderr is not None:
            monitor_stderr.close()
        data = serial.read_bytes() if serial.exists() else b""
        checks, observations = _serial_checks(data)
        checks["qemu_clean_exit"] = bool(result["checks"].get("qemu_clean_exit", False))
        result["checks"] = checks
        result["serial"] = {
            "path": str(serial), "sha256": hashlib.sha256(data).hexdigest(),
            "bytes": len(data), "text": observations["text"],
        }
        result["observations"] = {k: v for k, v in observations.items() if k != "text"}
        monitor_data = (monitor_stderr_path.read_bytes()
                        if monitor_stderr_path.exists() else b"")
        result["monitor_stderr"] = monitor_data.decode("utf-8", "replace")
        before_errors = len(result["errors"])
        _check_unchanged(artifacts, ("x86_disk", "x86_kernel"), result["errors"])
        for error in result["errors"][before_errors:]:
            _record_stage_error(result, "artifacts", error)
        result["status"] = "pass" if not result["errors"] and all(checks.values()) else "fail"
        result["run_id"] = run_id
        result["results"] = _x86_capability_results(result, artifacts)
    return result


DEVICE_MAC = bytes.fromhex("020000000001")
CHALLENGE_MAGIC = b"MTCH0001"
ACK_MAGIC = b"MTACK001"
NATIVE_FRAME_SIZE = 74
NATIVE_PAYLOAD_SIZE = 32


def _network_details(path):
    data = _regular(path).read_bytes()
    if len(data) != 18:
        raise ValueError(f"network fixture must be 18 bytes, got {len(data)}")
    local_ip, peer_ip = data[:4], data[4:8]
    host_mac = data[8:14]
    _, _, run_id = struct.unpack("!8s6sI", data)
    if not run_id:
        raise ValueError("network fixture has a zero run ID")
    return {"local_ip": local_ip, "peer_ip": peer_ip,
            "host_mac": host_mac, "run_id": run_id}


def _network_run_id(path):
    return _network_details(path)["run_id"]


def _internet_checksum(data):
    if len(data) % 2:
        data += b"\0"
    total = sum(value for value, in struct.iter_unpack("!H", data))
    while total > 0xFFFF:
        total = (total >> 16) + (total & 0xFFFF)
    return (~total) & 0xFFFF


def _checksum_ok(data):
    return _internet_checksum(data) == 0


def _expected_arm_records(name):
    scenario = next(item for item in ARM_SCENARIOS if item[0] == name)
    _, stage, terminal_error, _ = scenario
    details = [ARM_DT, 0, 0, 0, ARM_ENDPOINTS, 0, 6]
    if terminal_error is not None:
        details[stage] = 0
    return [(index, None if index < stage else terminal_error, details[index])
            for index in range(stage + 1)]


def validate_arm_snapshots(trace_dir, run_id):
    trace_dir = Path(trace_dir)
    expected_names = {f"sim-{run_id}-{name}.bin" for name, *_ in ARM_SCENARIOS}
    snapshots, errors = [], []
    try:
        actual_names = {path.name for path in trace_dir.iterdir()}
    except OSError as exc:
        return snapshots, [f"cannot list fresh trace directory: {exc}"]
    if actual_names != expected_names:
        errors.append(f"trace file set mismatch: missing={sorted(expected_names - actual_names)}, "
                      f"extra={sorted(actual_names - expected_names)}")
    for name, *_ in ARM_SCENARIOS:
        path = trace_dir / f"sim-{run_id}-{name}.bin"
        try:
            data = pi_boot_trace.read_snapshot(path)
            records = pi_boot_trace.decode_trace(data, expected_run=run_id)
            actual = [(record.stage, record.error, record.detail) for record in records]
            expected = _expected_arm_records(name)
            if actual != expected:
                raise ValueError(f"expected stages/errors/details {expected}, got {actual}")
            snapshots.append({
                "scenario": name, "path": str(path),
                "sha256": hashlib.sha256(data).hexdigest(),
                "records": [{
                    "stage": record.stage, "error": record.error,
                    "error_name": pi_boot_trace.ERRORS[record.error] if record.error is not None else None,
                    "elapsed_us": record.elapsed_us, "detail": record.detail,
                    "run_id": record.run_id,
                } for record in records],
            })
        except (OSError, ValueError) as exc:
            errors.append(f"{name}: {type(exc).__name__}: {exc}")
    return snapshots, errors


def _event_fields(event):
    return {field: getattr(event, field) for field in
            ("sender", "run_id", "sequence", "elapsed_ms", "kind", "payload")}


def validate_diagnostics(capture, run_id):
    if not isinstance(capture, dict) or capture.get("ok") is not True:
        raise ValueError("ARM checker did not complete successfully")
    raw = capture.get("datagrams")
    saved = capture.get("events")
    if not isinstance(raw, list) or len(raw) != 6:
        raise ValueError(f"expected six captured diagnostic datagrams, got {len(raw) if isinstance(raw, list) else 'non-list'}")
    if not isinstance(saved, list) or len(saved) != 6:
        raise ValueError("checker did not return six diagnostic events")
    events = []
    previous_elapsed = -1
    for sequence, item in enumerate(raw):
        data = bytes.fromhex(item["hex"])
        event = pi_diagnostics.decode_datagram(data, item.get("sender", ""))
        expected_kind, expected_payload = pi_diagnostics.TRIAL_EVENTS[sequence]
        if (event.run_id != run_id or event.sequence != sequence
                or event.kind != expected_kind or event.payload != expected_payload
                or event.elapsed_ms < previous_elapsed or event.elapsed_ms >= 12000):
            raise ValueError(f"unexpected diagnostic event at sequence {sequence}")
        if saved[sequence] != _event_fields(event):
            raise ValueError(f"captured event mismatch at sequence {sequence}")
        previous_elapsed = event.elapsed_ms
        events.append({
            **_event_fields(event), "kind_name": pi_diagnostics.KIND_NAMES[event.kind],
            "datagram_sha256": hashlib.sha256(data).hexdigest(), "datagram_hex": data.hex(),
        })
    return {"status": "pass", "count": 6, "events": events}


def _native_frame(frame, source_ip, destination_ip, source_mac, destination_mac,
                  source_port, destination_port, payload, ip_id=None):
    if not isinstance(frame, bytes) or len(frame) != NATIVE_FRAME_SIZE:
        raise ValueError(f"native Ethernet frame must be {NATIVE_FRAME_SIZE} bytes")
    if frame[:6] != destination_mac or frame[6:12] != source_mac:
        raise ValueError("native Ethernet source/destination addresses mismatch")
    if frame[12:14] != b"\x08\x00":
        raise ValueError("native exchange must use Ethernet IPv4")
    ip = frame[14:34]
    if ip[0] != 0x45:
        raise ValueError("native IPv4 packet must have no options")
    if struct.unpack_from("!H", ip, 2)[0] != NATIVE_FRAME_SIZE - 14:
        raise ValueError("native IPv4 total length mismatch")
    flags_fragment = struct.unpack_from("!H", ip, 6)[0]
    if flags_fragment & 0xBFFF:
        raise ValueError("native IPv4 packet must not be fragmented or use the reserved flag")
    if ip[8] == 0 or ip[9] != 17:
        raise ValueError("native exchange must use IPv4 UDP with a nonzero TTL")
    if ip_id is not None and struct.unpack_from("!H", ip, 4)[0] != ip_id:
        raise ValueError("native IPv4 identification mismatch")
    if ip[12:16] != source_ip or ip[16:20] != destination_ip:
        raise ValueError("native IPv4 source/destination addresses mismatch")
    if not _checksum_ok(ip):
        raise ValueError("native IPv4 header checksum mismatch")
    udp = frame[34:]
    source, destination, length, checksum = struct.unpack("!HHHH", udp[:8])
    if (source, destination) != (source_port, destination_port):
        raise ValueError("native UDP source/destination ports mismatch")
    if length != len(udp) or length != NATIVE_PAYLOAD_SIZE + 8:
        raise ValueError("native UDP length mismatch")
    if checksum == 0 or not _checksum_ok(
            source_ip + destination_ip + b"\0\x11" + udp[4:6] + udp):
        raise ValueError("native UDP checksum mismatch")
    if udp[8:] != payload:
        raise ValueError("native UDP payload mismatch")


def validate_native_exchange(capture, network):
    if not isinstance(capture, dict) or capture.get("ok") is not True:
        raise ValueError("ARM checker did not complete successfully")
    exchange = capture.get("native_exchange")
    if not isinstance(exchange, dict) or set(exchange) != {"challenge_frame_hex", "ack_frame_hex"}:
        raise ValueError("checker did not return exactly one native challenge and ACK")
    try:
        challenge = bytes.fromhex(exchange["challenge_frame_hex"])
        ack = bytes.fromhex(exchange["ack_frame_hex"])
    except (KeyError, TypeError, ValueError) as exc:
        raise ValueError(f"invalid native frame hex: {exc}") from exc
    run_id = network["run_id"]
    challenge_payload = CHALLENGE_MAGIC + struct.pack("!I", run_id)
    if len(challenge) != NATIVE_FRAME_SIZE:
        raise ValueError(f"native challenge frame must be {NATIVE_FRAME_SIZE} bytes")
    token = challenge[54:74]
    expected_challenge = challenge_payload + token
    expected_ack = ACK_MAGIC + struct.pack("!I", run_id) + token
    _native_frame(challenge, network["peer_ip"], network["local_ip"],
                  network["host_mac"], DEVICE_MAC, 5000, 5001,
                  expected_challenge)
    _native_frame(ack, network["local_ip"], network["peer_ip"],
                  DEVICE_MAC, network["host_mac"], 5001, 5000, expected_ack, 6)
    return {"status": "pass", "challenge_frame_hex": challenge.hex(),
            "ack_frame_hex": ack.hex(), "token_sha256": hashlib.sha256(token).hexdigest()}


def _run_arm(args, artifacts, run_dir):
    result = _target("ARMv6 Raspberry Pi 1 Model B+ (Unicorn simulator)",
                     "fresh ARM1176 simulation, exported RAM snapshots, loopback UDP and native challenge/ACK")
    checker = _regular(args.arm_checker)
    image = artifacts["arm_image"]["path"]
    elf = artifacts["arm_elf"]["path"]
    network = artifacts["arm_network"]["path"]
    network_details = _network_details(network)
    run_id = network_details["run_id"]
    result["run_id"] = run_id
    trace_dir = run_dir / "arm-traces"
    capture_path = run_dir / "arm-events.json"
    command = [
        args.python, str(checker), image,
        "--kernel-elf", elf, "--network", network, "--trace-dir", str(trace_dir),
        "--events-json", str(capture_path),
    ]
    result["command"] = command
    result["checker"] = str(checker)
    result["trace_dir"] = str(trace_dir)
    completed = None
    try:
        environment = os.environ.copy()
        environment["PYTHONDONTWRITEBYTECODE"] = "1"
        completed = subprocess.run(
            command, cwd=str(checker.parent), shell=False, env=environment,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
            errors="replace", timeout=args.arm_timeout,
        )
        result["returncode"] = completed.returncode
        result["stdout"] = completed.stdout
        result["stderr"] = completed.stderr
        if completed.returncode != 0:
            _record_stage_error(result, "checker", f"ARM checker exit status {completed.returncode}")
    except subprocess.TimeoutExpired as exc:
        _record_stage_error(result, "checker",
                            f"ARM simulator timeout after {args.arm_timeout} seconds")
        result["stdout"] = (exc.stdout or b"").decode("utf-8", "replace") \
            if isinstance(exc.stdout, bytes) else (exc.stdout or "")
        result["stderr"] = (exc.stderr or b"").decode("utf-8", "replace") \
            if isinstance(exc.stderr, bytes) else (exc.stderr or "")
    except (OSError, ValueError, subprocess.SubprocessError) as exc:
        _record_stage_error(result, "checker", f"{type(exc).__name__}: {exc}")
        result["stdout"] = ""
        result["stderr"] = ""

    snapshots, snapshot_errors = validate_arm_snapshots(trace_dir, run_id)
    result["snapshots"] = snapshots
    for error in snapshot_errors:
        _record_stage_error(result, "snapshots", error)
    capture = None
    try:
        capture = json.loads(capture_path.read_text())
        result["diagnostics"] = validate_diagnostics(capture, run_id)
        result["diagnostics"]["capture_sha256"] = hashlib.sha256(
            capture_path.read_bytes()).hexdigest()
    except (OSError, ValueError, KeyError, TypeError) as exc:
        result["diagnostics"] = {"status": "fail", "error": f"{type(exc).__name__}: {exc}"}
        result["errors"].append(f"diagnostic evidence: {exc}")
    try:
        if capture is None:
            raise ValueError("native exchange evidence is unavailable")
        result["native_exchange"] = validate_native_exchange(capture, network_details)
    except (OSError, ValueError, KeyError, TypeError) as exc:
        result["native_exchange"] = {"status": "fail", "error": f"{type(exc).__name__}: {exc}"}
        result["errors"].append(f"native exchange evidence: {exc}")
    before_errors = len(result["errors"])
    _check_unchanged(artifacts, ("arm_image", "arm_elf", "arm_network", "arm_checker"),
                     result["errors"])
    for error in result["errors"][before_errors:]:
        _record_stage_error(result, "artifacts", error)
    result["status"] = "pass" if not result["errors"] and len(snapshots) == 11 \
        and result["diagnostics"]["status"] == "pass" \
        and result["native_exchange"]["status"] == "pass" \
        and completed is not None and completed.returncode == 0 else "fail"
    result["results"] = _arm_capability_results(result, artifacts)
    return result


def _limitations():
    return {
        "blocked": {
            "hardware": {
                "status": "blocked",
                "reason": "No Pi access or hardware launcher is permitted by this offline harness.",
                "required": "Native B+ boot and physical Ethernet/UDP evidence",
            },
        },
        "unverified": {
            "udp": {
                "status": "unverified",
                "reason": "The ARM check proves deterministic-model loopback UDP and an emulated peer challenge/ACK; the optional QEMU probe proves only its explicit loopback exchange. Physical peer exchange and non-loopback UDP remain unproven.",
                "physical_peer_exchange": "unverified",
                "qemu_user_network_udp": "unverified",
                "qemu_socket_netdev_udp": "verified only when --qemu-network-probe passes",
            },
        },
    }


def run_conformance(args):
    fixtures = _load_fixtures(getattr(args, "capability_fixtures", None))
    artifacts = {
        "x86_disk": _artifact(args.x86_disk),
        "x86_kernel": _artifact(args.x86_kernel),
        "arm_image": _artifact(args.arm_image),
        "arm_elf": _artifact(args.arm_elf),
        "arm_network": _artifact(args.arm_network),
        "arm_checker": _artifact(args.arm_checker),
    }
    run_id = uuid.uuid4().hex
    started = datetime.now(timezone.utc).isoformat()
    work_dir = Path(args.work_dir).resolve()
    work_dir.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="wp03-", dir=str(work_dir)) as temporary:
        run_dir = Path(temporary)
        x86 = _run_x86(args, artifacts, run_dir, run_id)
        arm = _run_arm(args, artifacts, run_dir)
        qemu_udp = (_run_qemu_udp(args, artifacts, run_dir)
                    if getattr(args, "qemu_network_probe", False) else None)
    x86["images"] = {"boot_disk": artifacts["x86_disk"], "kernel": artifacts["x86_kernel"]}
    x86["tests"] = [{"name": name, "status": "pass" if passed else "fail"}
                    for name, passed in x86["checks"].items()]
    arm["images"] = {"image": artifacts["arm_image"], "elf": artifacts["arm_elf"],
                     "network": artifacts["arm_network"], "checker": artifacts["arm_checker"]}
    snapshot_by_name = {item["scenario"]: item for item in arm.get("snapshots", [])}
    arm["tests"] = [
        {"name": f"snapshot:{name}", "status": "pass" if name in snapshot_by_name else "fail"}
        for name, *_ in ARM_SCENARIOS
    ] + [
        {"name": "diagnostics:six-loopback-events",
         "status": arm.get("diagnostics", {}).get("status", "fail")},
        {"name": "native-exchange:fresh-udp-challenge-ack",
         "status": arm.get("native_exchange", {}).get("status", "fail")},
    ]
    results = _build_results(x86, arm, fixtures, artifacts, qemu_udp)
    capability_status = _results_status(results)
    targets = [x86, arm] + ([qemu_udp] if qemu_udp is not None else [])
    report = {
        "schema": "mantos-wp03-conformance-v2",
        "run_id": run_id,
        "started_at": started,
        "scope": "Offline QEMU and deterministic ARM1176 simulation; not physical hardware proof.",
        "artifacts": artifacts,
        "targets": targets,
        "qemu_udp": qemu_udp,
        "results": results,
        "capabilities": list(CAPABILITIES),
        "capability_statuses": {name: results[name]["status"] for name in CAPABILITIES},
        "startup": results["startup"],
        "sdk_hello": results["sdk_hello"],
        "udp": results["udp"],
        "file_access": results["file_access"],
        "evidence_types": _evidence_types(),
        "capability_status": capability_status,
        **_limitations(),
        "limitations": [
            "Temporary run artifacts are removed after their contents are validated and reported.",
            "The baseline disk's mrustc hello is not SDK Hello proof.",
            "No physical device, disk mount, external service, or hardware launcher was used.",
            "QEMU, ARM simulation, Linux-assisted and physical evidence are separate; no physical Pi success is claimed.",
        ],
    }
    failed = [target["target"] for target in report["targets"]
              if target["status"] != "pass"]
    unmet_capabilities = [name for name, item in results.items()
                          if item.get("status") != "pass"]
    offline_failed = bool(failed)
    report["offline_status"] = "fail" if offline_failed else "pass"
    report["status"] = report["offline_status"]
    unproven_only = bool(unmet_capabilities) and not any(
        item.get("status") in ("fail", "timeout") for item in results.values())
    report["release_status"] = "fail" if failed or (
        unmet_capabilities and not unproven_only) else "blocked"
    report["unmet_offline_gates"] = failed
    report["unmet_capability_gates"] = unmet_capabilities
    report["release_unmet_gates"] = failed + unmet_capabilities + [
        "physical-hardware", "non-loopback-udp"]
    report["exit_code"] = 1 if offline_failed else 0
    return report


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--x86-disk", "--x86-image", dest="x86_disk", type=Path, required=True)
    parser.add_argument("--x86-kernel", type=Path, required=True)
    parser.add_argument("--arm-image", type=Path, required=True)
    parser.add_argument("--arm-elf", type=Path, required=True)
    parser.add_argument("--arm-network", type=Path, required=True)
    parser.add_argument("--arm-checker", type=Path,
                        default=Path(__file__).resolve().parents[2] / "tools/checks/arm/check_ethernet.py")
    parser.add_argument("--work-dir", type=Path, default=Path.cwd())
    parser.add_argument("--qemu", default="qemu-system-x86_64")
    parser.add_argument("--python", default=sys.executable)
    parser.add_argument("--qemu-timeout", type=float, default=60.0)
    parser.add_argument("--qemu-network-probe", "--qemu-network", dest="qemu_network_probe",
                        action="store_true",
                        help="run the independent loopback-only QEMU E1000 UDP probe")
    parser.add_argument("--qemu-network-timeout", type=float, default=20.0)
    parser.add_argument("--arm-timeout", type=float, default=180.0)
    parser.add_argument("--capability-fixtures", type=Path,
                        help="optional JSON results for not-yet-connected capability producers")
    args = parser.parse_args(argv)
    if (not math.isfinite(args.qemu_timeout) or args.qemu_timeout <= 0
            or not math.isfinite(args.qemu_network_timeout) or args.qemu_network_timeout <= 0
            or not math.isfinite(args.arm_timeout) or args.arm_timeout <= 0):
        parser.error("timeouts must be finite positive numbers")
    try:
        report = run_conformance(args)
        code = report["exit_code"]
    except (OSError, ValueError, subprocess.SubprocessError) as exc:
        report = {
            "schema": "mantos-wp03-conformance-v2", "status": "fail",
            "offline_status": "fail", "release_status": "fail",
            "capability_status": "fail", "results": {},
            "capabilities": list(CAPABILITIES),
            "capability_statuses": {name: "fail" for name in CAPABILITIES},
            "startup": {"status": "fail", "errors": ["report could not be completed"]},
            "sdk_hello": {"status": "fail", "errors": ["report could not be completed"]},
            "udp": {"status": "fail", "errors": ["report could not be completed"]},
            "file_access": {"status": "fail", "errors": ["report could not be completed"]},
            "unmet_capability_gates": list(CAPABILITIES),
            "errors": [f"{type(exc).__name__}: {exc}"],
            **_limitations(),
        }
        code = 1
    print(json.dumps(report, indent=2, sort_keys=True))
    return code


if __name__ == "__main__":
    sys.exit(main())
