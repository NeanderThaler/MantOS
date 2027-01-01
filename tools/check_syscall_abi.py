#!/usr/bin/env python3
"""Check the documented syscall contract against current kernel and SDK sources."""

from pathlib import Path
import re
import sys


ROOT = Path(__file__).resolve().parents[1]
DOC = ROOT / "#documentation" / "syscalls.md"
DISPATCHER = ROOT / "kernel" / "shared" / "src" / "syscall.rs"
SDK = ROOT / "programs" / "sdk" / "src" / "lib.rs"
PROGRAMS = ROOT / "programs"
SYSCALL_COUNT = 97
# The numbers from 100 on belong to the tablet and the large programs and filesystem extensions.
SYSCALL_NUMBERS = frozenset(range(SYSCALL_COUNT)) | set(range(100, 108)) | {108, 109, 120, 121, 122, 123, 124} | set(range(126, 132)) | {132, 133, 134, 135, 136, 137, 138, 139, 140, 141} | set(range(142, 152)) | {152}


def read(relative):
    return (ROOT / relative).read_text(encoding="utf-8")


def constants(source, public=False):
    visibility = r"pub\s+" if public else r""
    pattern = rf"^\s*{visibility}const\s+(SYS_[A-Z0-9_]+)\s*:\s*u64\s*=\s*(\d+)\s*;"
    return [(name, int(number)) for name, number in re.findall(pattern, source, re.MULTILINE)]


def check_constants(label, rows, problems):
    by_name = {}
    by_number = {}
    for name, number in rows:
        if number not in SYSCALL_NUMBERS:
            problems.append(f"{label} has out-of-range number for {name}: {number}")
        if name in by_name:
            problems.append(f"{label} has duplicate symbolic name {name}")
        if number in by_number:
            problems.append(
                f"{label} has duplicate number {number} for {by_number[number]} and {name}"
            )
        by_name.setdefault(name, number)
        by_number.setdefault(number, name)
    return by_name


def documented_contract(source):
    rows = re.findall(
        r"^\|\s*(\d+)\s*\|\s*`(SYS_[A-Z0-9_]+)`\s*\|",
        source,
        flags=re.MULTILINE,
    )
    return [(int(number), name) for number, name in rows]


def sdk_coverage(source, sdk_names, problems):
    covered = set()
    pattern = r"syscall[123]\(\s*(SYS_[A-Z0-9_]+|\d+)"
    for token in re.findall(pattern, source):
        if token.startswith("SYS_"):
            if token not in sdk_names:
                problems.append(f"SDK calls undeclared symbolic syscall {token}")
                continue
            covered.add(sdk_names[token])
        else:
            number = int(token)
            if number not in SYSCALL_NUMBERS:
                problems.append(f"SDK has out-of-range syscall number: {number}")
            covered.add(number)
    return covered


def direct_traps():
    """Find programs that bypass the SDK with their own inline assembly."""
    return [
        path.relative_to(ROOT).as_posix()
        for path in sorted(PROGRAMS.glob("*/src/**/*.rs"))
        if path.relative_to(PROGRAMS).parts[0] != "sdk"
        and re.search(r"\basm!\s*\(", path.read_text(encoding="utf-8"))
    ]


def main():
    documentation = DOC.read_text(encoding="utf-8")
    dispatcher = DISPATCHER.read_text(encoding="utf-8")
    sdk_source = read("programs/sdk/src/lib.rs")

    problems = []
    kernel_names = check_constants(
        "dispatcher", constants(dispatcher, public=True), problems
    )
    sdk_names = check_constants("SDK", constants(sdk_source), problems)
    documented_rows = documented_contract(documentation)
    documented_names = check_constants(
        "documentation", [(name, number) for number, name in documented_rows], problems
    )

    assigned = SYSCALL_NUMBERS
    if len(kernel_names) != len(assigned) or set(kernel_names.values()) != assigned:
        problems.append("dispatcher syscall numbers do not match the assigned set")
    if len(documented_rows) != len(assigned) or set(documented_names.values()) != assigned:
        problems.append("documentation syscall numbers do not match the assigned set")
    if set(kernel_names) != set(documented_names):
        problems.append("documentation symbolic names differ from dispatcher names")
    for name, number in kernel_names.items():
        if name in documented_names and documented_names[name] != number:
            problems.append(f"documentation number differs for {name}")
    if sdk_names != {
        name: number for name, number in kernel_names.items() if name in sdk_names
    }:
        problems.append("SDK symbolic names or numbers differ from dispatcher")

    sdk_sources = "\n".join(
        path.read_text(encoding="utf-8")
        for path in (ROOT / "programs" / "sdk" / "src").glob("*.rs")
    )
    sdk = sdk_coverage(sdk_sources, sdk_names, problems)
    actual_gaps = SYSCALL_NUMBERS - sdk
    if actual_gaps:
        problems.append(f"SDK has no wrapper for calls {sorted(actual_gaps)}")
    for path in direct_traps():
        problems.append(f"{path} uses inline assembly instead of the SDK")

    if problems:
        for problem in problems:
            print(f"error: {problem}", file=sys.stderr)
        return 1

    print(
        f"PASS: {len(kernel_names)} dispatcher calls match "
        f"{len(documented_rows)} documented rows in the assigned syscall set"
    )
    print(f"PASS: SDK covers all {len(sdk)} calls and no program bypasses it")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
