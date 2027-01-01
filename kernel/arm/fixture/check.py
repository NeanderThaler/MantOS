#!/usr/bin/env python3
"""Run the isolated RAM-only Pi kernel fixture once in QEMU."""

import argparse
import json
from pathlib import Path
import re
import struct
import subprocess
import sys
import time


ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "tools/checks/arm"))
from check_native_log import ARMING_END, DTB, STUB, device_tree  # noqa: E402


PASSED = 0x600D0000


def symbol(elf, name):
    symbols = subprocess.check_output(["readelf", "-sW", elf], text=True)
    match = re.search(rf"^\s*\d+: (\w+) .* {re.escape(name)}$", symbols, re.M)
    if match is None:
        raise AssertionError(f"Missing ELF symbol {name}")
    return int(match[1], 16)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--qemu", default="qemu-system-arm")
    parser.add_argument("--image", type=Path, required=True)
    args = parser.parse_args()
    image = args.image.resolve()
    elf = image.with_suffix(".elf")
    output = ROOT / "kernel/arm/fixture/target/qemu"
    output.mkdir(parents=True, exist_ok=True)
    serial = output / "serial.log"
    guest_log = output / "guest.log"
    stderr = output / "qemu-stderr.log"
    run_log = output / "run.log"

    raw = image.read_bytes()
    if raw.count(ARMING_END) != 1:
        raise AssertionError("Fixture watchdog arming sequence not found")
    entry = 0x8000 + raw.index(ARMING_END) + len(ARMING_END)
    stub = output / "stub.bin"
    tree = output / "tree.dtb"
    stub.write_bytes(struct.pack("<4I", 0xE59F2000, 0xE59FF000, DTB, entry))
    tree.write_bytes(device_tree())
    result_address = symbol(elf, "FIXTURE_RESULT")
    stage_address = symbol(elf, "FIXTURE_STAGE")
    command = [
        args.qemu, "-M", "raspi1ap", "-display", "none",
        "-serial", f"file:{serial}", "-monitor", "none", "-qmp", "stdio",
        "-action", "reboot=shutdown,shutdown=pause",
        "-d", "guest_errors", "-D", str(guest_log),
        "-device", f"loader,file={stub},addr={STUB},force-raw=on",
        "-device", f"loader,file={image},addr=0x8000,force-raw=on",
        "-device", f"loader,file={tree},addr={DTB},force-raw=on",
        "-device", f"loader,addr={STUB},cpu-num=0",
        "-icount", "shift=8,sleep=off",
    ]
    transcript = []
    with stderr.open("w") as errors:
        process = subprocess.Popen(
            command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=errors, text=True, bufsize=1,
        )

        def call(name, **arguments):
            request = json.dumps({"execute": name, "arguments": arguments})
            transcript.append(request)
            print(request, file=process.stdin, flush=True)
            for line in process.stdout:
                transcript.append(line.rstrip())
                reply = json.loads(line)
                if "return" in reply:
                    return reply["return"]
                if "error" in reply:
                    raise AssertionError(reply)
            raise AssertionError("QEMU exited during QMP")

        def word(address):
            reply = call(
                "human-monitor-command",
                **{"command-line": f"xp /1xw {address:#x}"},
            )
            return int(reply.split(":")[1], 16)

        result = 0
        stage = 0
        failure = None
        try:
            transcript.append(process.stdout.readline().rstrip())
            call("qmp_capabilities")
            deadline = time.monotonic() + 30
            while result == 0:
                if time.monotonic() >= deadline:
                    failure = "Fixture did not publish a result within 30 seconds"
                    break
                if process.poll() is not None:
                    failure = f"QEMU exited with status {process.returncode}"
                    break
                result = word(result_address)
                if result == 0:
                    time.sleep(0.05)
            stage = word(stage_address) if result else 0
            if failure is None and result != PASSED:
                failure = f"Fixture result {result:#x}, stage {stage}"
            elif failure is None and stage != 5:
                failure = f"Fixture completed only through stage {stage}"
        except Exception as error:
            failure = f"{type(error).__name__}: {error}"
        finally:
            if process.poll() is None:
                process.kill()
            process.wait(timeout=10)

    serial_text = serial.read_text(errors="replace") if serial.exists() else "No serial log"
    guest_text = guest_log.read_text(errors="replace") if guest_log.exists() else "No guest log"
    error_text = stderr.read_text(errors="replace")
    report = "\n".join([
        "COMMAND: " + " ".join(command),
        "QMP:", *transcript,
        "SERIAL:", serial_text,
        "GUEST:", guest_text,
        "QEMU STDERR:", error_text,
        f"RESULT: {result:#x}", f"STAGE: {stage}",
        f"FAILURE: {failure or 'none'}",
    ])
    run_log.write_text(report + "\n")
    print(report)
    if failure is not None:
        raise SystemExit(1)
    print(f"QEMU fixture passed; full log: {run_log}")


if __name__ == "__main__":
    main()
