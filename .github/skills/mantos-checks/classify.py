#!/usr/bin/env python3
"""Is a failed emulator check only a timeout?

usage: classify.py KIND STATUS LOG [FOLDER]

Exit status 0 and one line with the reason, if everything that failed is a time
limit. Anything else, also anything unknown, is status 1: the check has failed.
KIND says how the check reports: `scenarios` (the checks of the Pi in QEMU),
`regression` (tools/qemu/qemu_regression.py) or `traceback` (a check of the PC which
stops at the first error). FOLDER has what the check saved; its serial logs are
searched for a crash of the guest.
"""

from pathlib import Path
import re
import sys

# Signs of a crash. With one of them a timeout is only the consequence.
CRASH = re.compile(
    r"Kernel panic|Kernel stopped:|kernel fault|kernel stack nearly full|QEMU exited|"
    r"Segmentation fault|core dumped|Assertion [`'].*failed|"
    r"^qemu-system-\S+: (?!terminating on signal 15\b|warning: )", re.M)

# Only whole lines: guest programs may print "timed out" in any output.
SCENARIO = re.compile(
    r"FAIL  (?:(?!Error).)+?: (?:TimeoutError: timed out|AssertionError: (?:"
    r"TimeoutError: timed out(?: at \S+)?|stuck at \S+|stuck after \d+ seconds|"
    r"no result: the image is stuck))")
REGRESSION = re.compile(
    r"FAIL: (?:timeout waiting for .+|timed out|Command .+ timed out after [\d.]+ seconds)")
EXCEPTION = re.compile(r"(?:TimeoutError|RuntimeError): timeout waiting for .+")


def scenarios(lines):
    """`FAIL  name: Type: message` for each scenario, then the count of the passed ones."""
    failures = [line for line in lines if line.startswith("FAIL")]
    totals = [(at, found) for at, line in enumerate(lines)
              if (found := re.match(r"(\d+)/(\d+) emulated scenarios passed", line))]
    if not failures or len(totals) != 1 or not all(map(SCENARIO.fullmatch, failures)):
        return None
    at, total = totals[0]
    if int(total[2]) - int(total[1]) != len(failures):
        return None
    if not all(line.startswith("make") for line in lines[at + 1:]):
        return None
    return "; ".join(line.removeprefix("FAIL  ") for line in failures)


def regression(lines):
    """One `FAIL: message`, wherever the buffers of Python have put it."""
    failures = [line for line in lines if line.startswith("FAIL")]
    if len(failures) != 1 or not REGRESSION.fullmatch(failures[0]):
        return None
    return failures[0].removeprefix("FAIL: ")


def traceback(lines):
    """One exception which ends the script."""
    if sum(line.startswith("Traceback ") for line in lines) != 1:
        return None
    if any(line.startswith(("FAIL", "During handling of the above exception",
                            "The above exception was the direct cause")) for line in lines):
        return None
    return lines[-1] if EXCEPTION.fullmatch(lines[-1]) else None


def classify(kind, status, log, serial=()):
    """The reason if this is only a timeout, else None."""
    # make ends with 2, a script with 1; anything else is a signal or a new case.
    if status != (2 if kind == "scenarios" else 1):
        return None
    if any(CRASH.search(text) for text in (log, *serial)):
        return None
    lines = [line.rstrip() for line in log.split("\n") if line.strip()]
    if kind != "traceback" and any(line.startswith("Traceback ") for line in lines):
        return None
    reason = {"scenarios": scenarios, "regression": regression, "traceback": traceback}[kind](lines)
    return reason and reason[:300]


def read(path):
    return path.read_bytes().decode("utf-8", "replace").replace("\r\n", "\n")


def main():
    kind, status, log = sys.argv[1:4]
    serial = []
    for folder in sys.argv[4:]:
        serial += [read(path) for pattern in ("*.serial", "serial*.log")
                   for path in Path(folder).rglob(pattern)]
    reason = classify(kind, int(status), read(Path(log)), serial)
    if reason is None:
        return 1
    print(reason)
    return 0


if __name__ == "__main__":
    sys.exit(main())
